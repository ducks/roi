//! PyPI adapter.
//!
//! PyPI has no JSON API from a maintainer to their projects, and the user
//! page is HTML only. So discovery runs the other way: read manifests from
//! the developer's repositories, then confirm via the project JSON that the
//! package points back at that repository. Scraping the user page was
//! rejected as fragile and discouraged by the platform.

use chrono::{DateTime, Utc};
use roi_core::{EventKind, SourcePlatform};
use serde::Deserialize;
use std::collections::BTreeMap;

use crate::adapter::{AuthRequirement, HistoricalCoverage, SourceAdapter, SourceCapabilities};
use crate::http::{HttpClient, SourceError};
use crate::registry::{PackageMetadata, PackageVersion, normalize_repo_url};

pub const API_BASE: &str = "https://pypi.org/pypi";

pub struct PyPiAdapter {
    http: HttpClient,
}

impl PyPiAdapter {
    pub fn new(http: HttpClient) -> Self {
        Self { http }
    }

    /// Full release history for one project.
    pub async fn project(&self, name: &str) -> Result<PackageMetadata, SourceError> {
        let url = format!("{API_BASE}/{name}/json");
        let resp: ProjectResponse = self.http.get_json(&url).await?;
        Ok(parse_project(name, resp))
    }

    /// Whether a project's declared repository matches one the developer
    /// owns, which is the confirmation step of manifest-first discovery.
    pub async fn confirms_repository(
        &self,
        name: &str,
        expected_owner: &str,
    ) -> Result<bool, SourceError> {
        let meta = self.project(name).await?;
        Ok(meta
            .declared_repo_slug()
            .is_some_and(|(owner, _)| owner.eq_ignore_ascii_case(expected_owner)))
    }
}

impl SourceAdapter for PyPiAdapter {
    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities {
            platform: SourcePlatform::PyPI,
            auth: AuthRequirement::None,
            historical: HistoricalCoverage::Complete,
            event_kinds: vec![
                EventKind::PackageFirstPublished,
                EventKind::PackageVersionPublished,
            ],
            rate_limit: "no documented limit on the JSON API; bounded concurrency is applied \
                         as a courtesy"
                .into(),
            pagination: "none; a project's full release history is one response".into(),
            completeness_notes: vec![
                "there is no JSON API mapping a maintainer to their projects, so discovery \
                 must start from repository manifests such as pyproject.toml or setup.py"
                    .into(),
                "a release can appear with an empty file list, in which case it has no \
                 retrievable upload timestamp and is skipped rather than dated by guesswork"
                    .into(),
                "the user page is HTML only; scraping it was rejected as fragile".into(),
            ],
            attribution_notes: vec![
                "release files carry upload timestamps but no publisher identity, so \
                 attribution depends on the project declaring a repository the developer owns"
                    .into(),
                "the author field is free text and is not a reliable identifier".into(),
            ],
            freshness: "updated on upload".into(),
        }
    }
}

/// Extract a distribution name from a repository manifest.
///
/// Used for manifest-first discovery. Parsing is deliberately minimal: the
/// goal is a candidate name to confirm against the registry, not a complete
/// manifest parse.
pub fn distribution_name_from_pyproject(contents: &str) -> Option<String> {
    let mut in_project = false;
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            // [project] is PEP 621; [tool.poetry] is the Poetry equivalent.
            in_project = line == "[project]" || line == "[tool.poetry]";
            continue;
        }
        if !in_project {
            continue;
        }
        if let Some(rest) = line.strip_prefix("name") {
            let rest = rest.trim_start();
            if let Some(value) = rest.strip_prefix('=') {
                let name = value.trim().trim_matches(['"', '\''].as_ref()).trim();
                if !name.is_empty() {
                    return Some(name.to_string());
                }
            }
        }
    }
    None
}

fn parse_project(name: &str, resp: ProjectResponse) -> PackageMetadata {
    let mut versions = Vec::new();
    for (version, files) in resp.releases {
        // A version with no files has no upload timestamp. Skipping it is
        // correct: inventing a date would fabricate an observation.
        let Some(earliest) = files.iter().filter_map(|f| f.upload_time_iso_8601).min() else {
            continue;
        };
        let yanked = !files.is_empty() && files.iter().all(|f| f.yanked);
        versions.push(PackageVersion {
            package: name.to_string(),
            version,
            published_at: earliest,
            yanked,
            published_by: None,
            downloads: None,
            prerelease_override: None,
        });
    }
    versions.sort_by_key(|v| v.published_at);

    // project_urls is the richer source; home_page is the fallback.
    let declared_repository = resp
        .info
        .project_urls
        .as_ref()
        .and_then(pick_repository_url)
        .or_else(|| {
            resp.info
                .home_page
                .clone()
                .filter(|u| normalize_repo_url(u).is_some())
        });

    PackageMetadata {
        platform: SourcePlatform::PyPI,
        name: name.to_string(),
        declared_repository,
        owners: Vec::new(),
        versions,
    }
}

/// Choose the most repository-like entry from `project_urls`.
///
/// Keys are free text, so preference is by key name first and then by any
/// value that parses as a repository URL.
fn pick_repository_url(urls: &BTreeMap<String, Option<String>>) -> Option<String> {
    const PREFERRED: [&str; 5] = ["source", "repository", "source code", "code", "homepage"];
    for key in PREFERRED {
        for (k, v) in urls {
            if k.to_ascii_lowercase() == key
                && let Some(url) = v.as_deref().filter(|u| normalize_repo_url(u).is_some())
            {
                return Some(url.to_string());
            }
        }
    }
    urls.values()
        .flatten()
        .find(|u| normalize_repo_url(u).is_some())
        .cloned()
}

// ---- Wire types --------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ProjectResponse {
    info: ProjectInfo,
    #[serde(default)]
    releases: BTreeMap<String, Vec<ReleaseFile>>,
}

#[derive(Debug, Deserialize)]
struct ProjectInfo {
    #[serde(default)]
    home_page: Option<String>,
    #[serde(default)]
    project_urls: Option<BTreeMap<String, Option<String>>>,
}

#[derive(Debug, Deserialize)]
struct ReleaseFile {
    #[serde(default)]
    upload_time_iso_8601: Option<DateTime<Utc>>,
    #[serde(default)]
    yanked: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_real_project_response() {
        let body = r#"{
            "info":{"author":"Kenneth Reitz","home_page":"https://requests.readthedocs.io",
                    "project_urls":{"Source":"https://github.com/psf/requests",
                                    "Documentation":"https://requests.readthedocs.io"}},
            "releases":{
              "2.0.0":[{"upload_time_iso_8601":"2013-09-24T11:00:00.000000Z","yanked":false}],
              "2.1.0":[{"upload_time_iso_8601":"2013-12-05T11:00:00.000000Z","yanked":false}]
            }}"#;
        let resp: ProjectResponse = serde_json::from_str(body).unwrap();
        let meta = parse_project("requests", resp);
        assert_eq!(meta.versions.len(), 2);
        assert_eq!(
            meta.declared_repo_slug(),
            Some(("psf".into(), "requests".into()))
        );
        // Versions are ordered by publication, not by version string.
        assert!(meta.versions[0].published_at < meta.versions[1].published_at);
    }

    #[test]
    fn a_release_with_no_files_is_skipped_not_dated_by_guesswork() {
        // Observed on the live API: some versions have an empty file list.
        let body = r#"{"info":{},"releases":{
            "0.0.1":[],
            "0.10.0":[{"upload_time_iso_8601":"2012-01-22T05:08:17.091441Z","yanked":false}]
        }}"#;
        let resp: ProjectResponse = serde_json::from_str(body).unwrap();
        let meta = parse_project("requests", resp);
        assert_eq!(meta.versions.len(), 1);
        assert_eq!(meta.versions[0].version, "0.10.0");
    }

    #[test]
    fn earliest_file_upload_dates_the_version() {
        let body = r#"{"info":{},"releases":{"1.0.0":[
            {"upload_time_iso_8601":"2026-01-02T00:00:00Z","yanked":false},
            {"upload_time_iso_8601":"2026-01-01T00:00:00Z","yanked":false}
        ]}}"#;
        let resp: ProjectResponse = serde_json::from_str(body).unwrap();
        let meta = parse_project("thing", resp);
        assert_eq!(
            meta.versions[0].published_at.to_rfc3339(),
            "2026-01-01T00:00:00+00:00"
        );
    }

    #[test]
    fn a_version_is_yanked_only_when_every_file_is() {
        let body = r#"{"info":{},"releases":{
            "1.0.0":[{"upload_time_iso_8601":"2026-01-01T00:00:00Z","yanked":true}],
            "1.0.1":[{"upload_time_iso_8601":"2026-01-02T00:00:00Z","yanked":true},
                     {"upload_time_iso_8601":"2026-01-02T00:00:00Z","yanked":false}]
        }}"#;
        let resp: ProjectResponse = serde_json::from_str(body).unwrap();
        let meta = parse_project("thing", resp);
        let v0 = meta.versions.iter().find(|v| v.version == "1.0.0").unwrap();
        let v1 = meta.versions.iter().find(|v| v.version == "1.0.1").unwrap();
        assert!(v0.yanked);
        assert!(!v1.yanked);
    }

    #[test]
    fn prefers_a_source_url_over_a_docs_homepage() {
        let body = r#"{"info":{"home_page":"https://docs.example.com",
            "project_urls":{"Documentation":"https://docs.example.com",
                            "Source":"https://github.com/ducks/thing"}},
            "releases":{}}"#;
        let resp: ProjectResponse = serde_json::from_str(body).unwrap();
        let meta = parse_project("thing", resp);
        assert_eq!(
            meta.declared_repo_slug(),
            Some(("ducks".into(), "thing".into()))
        );
    }

    #[test]
    fn a_null_project_url_value_does_not_panic() {
        // PyPI emits null values in project_urls.
        let body = r#"{"info":{"project_urls":{"Source":null}},"releases":{}}"#;
        let resp: ProjectResponse = serde_json::from_str(body).unwrap();
        let meta = parse_project("thing", resp);
        assert!(meta.declared_repository.is_none());
    }

    #[test]
    fn extracts_a_distribution_name_from_pep_621_pyproject() {
        let toml = r#"
[build-system]
requires = ["hatchling"]

[project]
name = "my-package"
version = "1.0.0"
"#;
        assert_eq!(
            distribution_name_from_pyproject(toml).as_deref(),
            Some("my-package")
        );
    }

    #[test]
    fn extracts_a_distribution_name_from_poetry_pyproject() {
        let toml = r#"
[tool.poetry]
name = "poetry-package"
version = "0.1.0"
"#;
        assert_eq!(
            distribution_name_from_pyproject(toml).as_deref(),
            Some("poetry-package")
        );
    }

    #[test]
    fn does_not_mistake_a_dependency_name_for_the_distribution() {
        let toml = r#"
[project]
name = "real-package"

[tool.ruff]
name = "not-this"
"#;
        assert_eq!(
            distribution_name_from_pyproject(toml).as_deref(),
            Some("real-package")
        );
    }

    #[test]
    fn a_pyproject_without_a_name_yields_nothing() {
        assert!(distribution_name_from_pyproject("[project]\nversion = \"1\"\n").is_none());
        assert!(distribution_name_from_pyproject("").is_none());
    }

    #[test]
    fn capabilities_explain_why_discovery_is_manifest_first() {
        let caps = PyPiAdapter::new(HttpClient::new("roi-test/0.1").unwrap()).capabilities();
        let notes = caps.completeness_notes.join(" ");
        assert!(notes.contains("no JSON API mapping a maintainer"));
        assert!(notes.contains("pyproject.toml"));
    }
}
