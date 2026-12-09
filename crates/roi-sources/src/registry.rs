//! Shared registry types and repository-URL normalization.

use chrono::{DateTime, Utc};
use roi_core::{Confidence, Event, EventKind, EventPayload, Evidence, SourcePlatform};

/// A package version as reported by a registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageVersion {
    pub package: String,
    pub version: String,
    pub published_at: DateTime<Utc>,
    pub yanked: bool,
    /// The registry's own record of who published. crates.io provides this
    /// per version; npm and PyPI do not.
    pub published_by: Option<String>,
    /// Lifetime downloads at collection time, where exposed. Never a
    /// period figure.
    pub downloads: Option<u64>,
    /// Prerelease status as stated by the registry, where it says.
    ///
    /// RubyGems reports this directly. The others leave it to be
    /// inferred from the version string, which is a heuristic and can be
    /// wrong for unconventional schemes.
    pub prerelease_override: Option<bool>,
}

impl PackageVersion {
    /// Whether this version is a prerelease.
    ///
    /// Prefers the registry's own statement where it makes one, falling
    /// back to the semver convention of a hyphenated suffix. The
    /// reference account's date-based versions such as `20261024.0.0`
    /// are correctly read as stable.
    pub fn is_prerelease(&self) -> bool {
        if let Some(stated) = self.prerelease_override {
            return stated;
        }
        let v = self.version.split('+').next().unwrap_or(&self.version);
        v.contains('-')
            || v.contains("alpha")
            || v.contains("beta")
            || v.contains("rc.")
            || v.ends_with("rc")
            // PEP 440 prerelease spellings, which do not use a hyphen.
            || v.contains("a0") && v.len() > 4 && v.split('.').count() > 2
    }
}

/// A package and its registry metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageMetadata {
    pub platform: SourcePlatform,
    pub name: String,
    /// The repository the package declares, if any. Four crates in the
    /// reference account declare none.
    pub declared_repository: Option<String>,
    pub owners: Vec<String>,
    pub versions: Vec<PackageVersion>,
}

impl PackageMetadata {
    /// Earliest known publication, which is when this package entered
    /// distribution.
    pub fn first_published_at(&self) -> Option<DateTime<Utc>> {
        self.versions.iter().map(|v| v.published_at).min()
    }

    /// The declared repository as an `owner/name` pair, if it is a
    /// recognizable forge URL.
    pub fn declared_repo_slug(&self) -> Option<(String, String)> {
        self.declared_repository
            .as_deref()
            .and_then(normalize_repo_url)
    }

    /// Convert versions into events.
    ///
    /// `published_by` drives attribution: where a registry names the
    /// publisher and it is the developer, the event is `Verified`. Where the
    /// registry is silent, attribution falls back to the supplied
    /// ownership-derived confidence rather than being assumed.
    pub fn to_events(
        &self,
        developer_logins: &[String],
        ownership_confidence: Confidence,
        collected_at: DateTime<Utc>,
    ) -> Vec<Event> {
        let first = self.first_published_at();
        self.versions
            .iter()
            .map(|v| {
                let (attribution, actor_login, is_bot) = match &v.published_by {
                    Some(publisher) => {
                        let matches_dev = developer_logins
                            .iter()
                            .any(|l| l.eq_ignore_ascii_case(publisher));
                        let bot = roi_core::Actor::looks_like_bot(publisher);
                        let conf = if matches_dev {
                            Confidence::Verified
                        } else if bot {
                            // Published by CI. The developer configured it,
                            // but did not perform this publication.
                            ownership_confidence
                        } else {
                            // Someone else published it.
                            Confidence::Ambiguous
                        };
                        (conf, Some(publisher.clone()), bot)
                    }
                    None => (ownership_confidence, None, false),
                };

                let is_first = Some(v.published_at) == first;
                let kind = if is_first {
                    EventKind::PackageFirstPublished
                } else {
                    EventKind::PackageVersionPublished
                };

                Event {
                    id: Event::derive_id(
                        self.platform,
                        kind,
                        &format!("{}@{}", self.name, v.version),
                        v.published_at,
                    ),
                    schema_version: roi_core::EVENT_SCHEMA_VERSION,
                    kind,
                    occurred_at: v.published_at,
                    platform: self.platform,
                    source_id: format!("{}@{}", self.name, v.version),
                    actor: actor_login.map(|login| roi_core::Actor {
                        platform: self.platform,
                        login,
                        platform_id: None,
                        is_bot,
                    }),
                    project: None,
                    payload: EventPayload::PackageVersion {
                        package: self.name.clone(),
                        version: v.version.clone(),
                        is_prerelease: v.is_prerelease(),
                        yanked: v.yanked,
                        published_by: v.published_by.clone(),
                    },
                    attribution,
                    evidence: vec![Evidence {
                        source_ref: format!("{}:versions[{}]", self.platform.slug(), v.version),
                        url: Some(package_url(self.platform, &self.name)),
                        collected_at,
                    }],
                }
            })
            .collect()
    }
}

/// Canonical web URL for a package.
pub fn package_url(platform: SourcePlatform, name: &str) -> String {
    match platform {
        SourcePlatform::CratesIo => format!("https://crates.io/crates/{name}"),
        SourcePlatform::Npm => format!("https://www.npmjs.com/package/{name}"),
        SourcePlatform::PyPI => format!("https://pypi.org/project/{name}/"),
        _ => format!("https://{}/{name}", platform.slug()),
    }
}

/// Extract `owner/name` from a forge repository URL.
///
/// Registry `repository` fields are free text and appear in many shapes.
/// Observed in the reference account: plain HTTPS URLs, and one pointing at
/// a different GitHub account entirely. Also handles `.git` suffixes, `git+`
/// prefixes, SSH form and deep links into a monorepo subdirectory.
pub fn normalize_repo_url(raw: &str) -> Option<(String, String)> {
    let s = raw.trim();
    let s = s.strip_prefix("git+").unwrap_or(s);

    // SSH form: git@github.com:owner/name.git
    let rest = if let Some(after) = s.strip_prefix("git@") {
        after.split_once(':').map(|(_host, path)| path)?
    } else {
        // Strip any scheme, then the host.
        let no_scheme = s.split_once("://").map(|(_, r)| r).unwrap_or(s);
        no_scheme.split_once('/').map(|(_host, path)| path)?
    };

    let mut parts = rest.split('/').filter(|p| !p.is_empty());
    let owner = parts.next()?.to_string();
    let name = parts.next()?.trim_end_matches(".git").to_string();

    if owner.is_empty() || name.is_empty() {
        return None;
    }
    // A URL whose path begins with a known non-repository segment is not a
    // repository link.
    if matches!(owner.as_str(), "tree" | "blob" | "pull" | "issues") {
        return None;
    }
    Some((owner, name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap()
    }

    fn version(v: &str, when: DateTime<Utc>, by: Option<&str>) -> PackageVersion {
        PackageVersion {
            package: "jobl".into(),
            version: v.into(),
            published_at: when,
            yanked: false,
            published_by: by.map(|s| s.to_string()),
            downloads: Some(499),
            prerelease_override: None,
        }
    }

    #[test]
    fn normalizes_the_repository_url_shapes_registries_actually_emit() {
        let cases = [
            ("https://github.com/ducks/jobl", ("ducks", "jobl")),
            ("https://github.com/ducks/jobl.git", ("ducks", "jobl")),
            ("git+https://github.com/ducks/jobl.git", ("ducks", "jobl")),
            ("git@github.com:ducks/jobl.git", ("ducks", "jobl")),
            ("http://github.com/ducks/jobl", ("ducks", "jobl")),
            ("https://gitlab.com/ducks/jobl", ("ducks", "jobl")),
            // Deep link into a monorepo subdirectory.
            (
                "https://github.com/ducks/lemma/tree/main/compiler",
                ("ducks", "lemma"),
            ),
            // The real cross-account case from the reference data.
            (
                "https://github.com/jakegoldsborough/whoami-spec",
                ("jakegoldsborough", "whoami-spec"),
            ),
        ];
        for (input, (owner, name)) in cases {
            let got = normalize_repo_url(input).unwrap_or_else(|| panic!("failed on {input}"));
            assert_eq!(got, (owner.to_string(), name.to_string()), "input {input}");
        }
    }

    #[test]
    fn rejects_urls_that_are_not_repositories() {
        assert!(normalize_repo_url("not a url").is_none());
        assert!(normalize_repo_url("https://github.com/ducks").is_none());
        assert!(normalize_repo_url("").is_none());
    }

    #[test]
    fn a_package_declaring_another_account_does_not_match_by_url_alone() {
        // whoami-cli declares a repository under a different account that
        // belongs to the same person. URL matching cannot know that, so it
        // must not silently attribute it.
        let meta = PackageMetadata {
            platform: SourcePlatform::CratesIo,
            name: "whoami-cli".into(),
            declared_repository: Some("https://github.com/jakegoldsborough/whoami-spec".into()),
            owners: vec!["ducks".into()],
            versions: vec![],
        };
        let (owner, _) = meta.declared_repo_slug().unwrap();
        assert_ne!(owner, "ducks");
    }

    #[test]
    fn first_publication_is_the_earliest_version() {
        let meta = PackageMetadata {
            platform: SourcePlatform::CratesIo,
            name: "jobl".into(),
            declared_repository: Some("https://github.com/ducks/jobl".into()),
            owners: vec!["ducks".into()],
            versions: vec![
                version("20251215.0.0", at(2025, 12, 15), Some("ducks")),
                version("20251214.0.1", at(2025, 12, 14), Some("ducks")),
            ],
        };
        assert_eq!(meta.first_published_at(), Some(at(2025, 12, 14)));
    }

    #[test]
    fn the_earliest_version_becomes_a_first_published_event() {
        let meta = PackageMetadata {
            platform: SourcePlatform::CratesIo,
            name: "jobl".into(),
            declared_repository: None,
            owners: vec!["ducks".into()],
            versions: vec![
                version("20251214.0.1", at(2025, 12, 14), Some("ducks")),
                version("20251215.0.0", at(2025, 12, 15), Some("ducks")),
            ],
        };
        let events = meta.to_events(
            &["ducks".to_string()],
            Confidence::StronglySupported,
            Utc::now(),
        );
        let firsts: Vec<_> = events
            .iter()
            .filter(|e| e.kind == EventKind::PackageFirstPublished)
            .collect();
        assert_eq!(firsts.len(), 1, "exactly one first publication per package");
        assert_eq!(firsts[0].occurred_at, at(2025, 12, 14));
    }

    #[test]
    fn a_version_the_registry_says_the_developer_published_is_verified() {
        let meta = PackageMetadata {
            platform: SourcePlatform::CratesIo,
            name: "jobl".into(),
            declared_repository: None,
            owners: vec!["ducks".into()],
            versions: vec![version("1.0.0", at(2026, 1, 1), Some("ducks"))],
        };
        let events = meta.to_events(&["ducks".into()], Confidence::Inferred, Utc::now());
        assert_eq!(events[0].attribution, Confidence::Verified);
    }

    #[test]
    fn a_version_published_by_someone_else_is_ambiguous_not_counted() {
        let meta = PackageMetadata {
            platform: SourcePlatform::CratesIo,
            name: "shared-crate".into(),
            declared_repository: None,
            owners: vec!["ducks".into(), "someone".into()],
            versions: vec![version("1.0.0", at(2026, 1, 1), Some("someone"))],
        };
        let events = meta.to_events(&["ducks".into()], Confidence::StronglySupported, Utc::now());
        assert_eq!(events[0].attribution, Confidence::Ambiguous);
        assert!(!events[0].attribution.counts_by_default());
    }

    #[test]
    fn a_ci_published_version_is_flagged_as_a_bot_not_as_the_developer() {
        let meta = PackageMetadata {
            platform: SourcePlatform::CratesIo,
            name: "replaybook".into(),
            declared_repository: None,
            owners: vec!["ducks".into()],
            versions: vec![version(
                "1.0.0",
                at(2026, 1, 1),
                Some("github-actions[bot]"),
            )],
        };
        let events = meta.to_events(&["ducks".into()], Confidence::StronglySupported, Utc::now());
        assert!(events[0].is_automated());
        // Still attributed to the project owner, because they configured
        // the pipeline, but visibly automated.
        assert_eq!(events[0].attribution, Confidence::StronglySupported);
    }

    #[test]
    fn a_registry_with_no_publisher_field_falls_back_to_ownership() {
        // npm and PyPI expose publication dates without a publisher.
        let meta = PackageMetadata {
            platform: SourcePlatform::Npm,
            name: "practice-npm-package".into(),
            declared_repository: None,
            owners: vec!["ducks".into()],
            versions: vec![version("1.0.3", at(2016, 10, 14), None)],
        };
        let events = meta.to_events(&["ducks".into()], Confidence::StronglySupported, Utc::now());
        assert_eq!(events[0].attribution, Confidence::StronglySupported);
        assert!(events[0].actor.is_none());
    }

    #[test]
    fn prerelease_detection_treats_date_versions_as_stable() {
        let stable = version("20261024.0.0", at(2026, 10, 24), None);
        assert!(!stable.is_prerelease(), "date-based versions are stable");

        for v in ["1.0.0-alpha.1", "2.0.0-rc.1", "1.0.0-beta"] {
            let pre = version(v, at(2026, 1, 1), None);
            assert!(pre.is_prerelease(), "{v} should be a prerelease");
        }
        for v in ["1.0.0", "0.1.3", "20251215.0.0"] {
            let s = version(v, at(2026, 1, 1), None);
            assert!(!s.is_prerelease(), "{v} should be stable");
        }
    }

    #[test]
    fn a_registrys_own_prerelease_statement_beats_the_string_heuristic() {
        // RubyGems states this directly. Its answer must win, including
        // when it contradicts what the version string suggests.
        let mut stated_stable = version("1.0.0-alpha", at(2026, 1, 1), None);
        stated_stable.prerelease_override = Some(false);
        assert!(
            !stated_stable.is_prerelease(),
            "the registry says stable, so the hyphen heuristic must not override it"
        );

        let mut stated_pre = version("1.0.0", at(2026, 1, 1), None);
        stated_pre.prerelease_override = Some(true);
        assert!(stated_pre.is_prerelease());
    }

    #[test]
    fn without_a_statement_the_string_heuristic_still_applies() {
        let v = version("1.0.0-rc.1", at(2026, 1, 1), None);
        assert!(v.prerelease_override.is_none());
        assert!(v.is_prerelease());
    }

    #[test]
    fn build_metadata_does_not_make_a_version_a_prerelease() {
        let v = version("1.0.0+spec-1.1.0", at(2026, 1, 1), None);
        assert!(!v.is_prerelease());
    }

    #[test]
    fn event_ids_are_stable_so_recollection_is_idempotent() {
        let meta = PackageMetadata {
            platform: SourcePlatform::CratesIo,
            name: "jobl".into(),
            declared_repository: None,
            owners: vec!["ducks".into()],
            versions: vec![version("1.0.0", at(2026, 1, 1), Some("ducks"))],
        };
        let a = meta.to_events(&["ducks".into()], Confidence::Verified, Utc::now());
        let b = meta.to_events(&["ducks".into()], Confidence::Verified, Utc::now());
        assert_eq!(a[0].id, b[0].id);
    }
}
