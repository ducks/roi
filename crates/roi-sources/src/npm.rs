//! npm adapter.
//!
//! npm exposes maintainer search and a per-package `time` map of version to
//! publication timestamp. It does not say which maintainer published a
//! given version, so attribution rests on package ownership rather than on
//! a per-version record.

use chrono::{DateTime, Utc};
use roi_core::{EventKind, SourcePlatform};
use serde::Deserialize;
use std::collections::BTreeMap;

use crate::adapter::{AuthRequirement, HistoricalCoverage, SourceAdapter, SourceCapabilities};
use crate::http::{HttpClient, SourceError};
use crate::registry::{PackageMetadata, PackageVersion};

pub const REGISTRY_BASE: &str = "https://registry.npmjs.org";

pub struct NpmAdapter {
    http: HttpClient,
}

impl NpmAdapter {
    pub fn new(http: HttpClient) -> Self {
        Self { http }
    }

    /// Packages listing an account as maintainer.
    pub async fn packages_for_maintainer(&self, login: &str) -> Result<Vec<String>, SourceError> {
        let mut out = Vec::new();
        let mut from = 0usize;
        loop {
            let url =
                format!("{REGISTRY_BASE}/-/v1/search?text=maintainer:{login}&size=250&from={from}");
            let resp: SearchResponse = self.http.get_json(&url).await?;
            let got = resp.objects.len();
            out.extend(resp.objects.into_iter().map(|o| o.package.name));
            if got < 250 || out.len() >= resp.total as usize {
                break;
            }
            from += got;
            if from > 5_000 {
                break;
            }
        }
        Ok(out)
    }

    /// Full version history from the packument.
    pub async fn packument(&self, name: &str) -> Result<PackageMetadata, SourceError> {
        let url = format!("{REGISTRY_BASE}/{name}");
        let resp: Packument = self.http.get_json(&url).await?;
        Ok(parse_packument(name, resp))
    }

    /// Downloads over a date range.
    ///
    /// Unlike crates.io, npm does support ranged download queries, so this
    /// can be a genuine period metric rather than a lifetime snapshot.
    pub async fn downloads_in_range(
        &self,
        name: &str,
        from: &str,
        to: &str,
    ) -> Result<u64, SourceError> {
        let url = format!("https://api.npmjs.org/downloads/point/{from}:{to}/{name}");
        let resp: DownloadPoint = self.http.get_json(&url).await?;
        Ok(resp.downloads)
    }
}

impl SourceAdapter for NpmAdapter {
    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities {
            platform: SourcePlatform::Npm,
            auth: AuthRequirement::None,
            historical: HistoricalCoverage::Complete,
            event_kinds: vec![
                EventKind::PackageFirstPublished,
                EventKind::PackageVersionPublished,
            ],
            rate_limit: "no documented limit on the public registry; bounded concurrency is \
                         applied as a courtesy"
                .into(),
            pagination: "search uses from and size, with size capped at 250".into(),
            completeness_notes: vec![
                "the packument time map covers every published version".into(),
                "unpublished versions disappear from the registry entirely and leave no trace"
                    .into(),
                "download statistics support explicit date ranges, so unlike crates.io they \
                 can be a genuine period metric"
                    .into(),
            ],
            attribution_notes: vec![
                "the packument records publication dates but not which maintainer published \
                 each version, so per-version attribution is weaker than crates.io"
                    .into(),
                "maintainer search reflects current maintainers, not maintainers at the time \
                 of a past publication"
                    .into(),
            ],
            freshness: "updated on publication".into(),
        }
    }
}

fn parse_packument(name: &str, p: Packument) -> PackageMetadata {
    // The time map includes synthetic "created" and "modified" keys that
    // are not versions and must not become version events.
    let versions: Vec<PackageVersion> = p
        .time
        .iter()
        .filter(|(k, _)| k.as_str() != "created" && k.as_str() != "modified")
        .map(|(version, when)| PackageVersion {
            package: name.to_string(),
            version: version.clone(),
            published_at: *when,
            // A version absent from the versions map but present in time
            // was unpublished or deprecated.
            yanked: !p.versions.contains_key(version),
            published_by: None,
            downloads: None,
            prerelease_override: None,
        })
        .collect();

    let declared_repository = p
        .repository
        .map(|r| match r {
            RepositoryField::Url { url } => url,
            RepositoryField::Plain(s) => s,
        })
        .filter(|s| !s.trim().is_empty());

    PackageMetadata {
        platform: SourcePlatform::Npm,
        name: name.to_string(),
        declared_repository,
        owners: p.maintainers.into_iter().map(|m| m.name).collect(),
        versions,
    }
}

// ---- Wire types --------------------------------------------------------

#[derive(Debug, Deserialize)]
struct SearchResponse {
    total: u64,
    objects: Vec<SearchObject>,
}

#[derive(Debug, Deserialize)]
struct SearchObject {
    package: SearchPackage,
}

#[derive(Debug, Deserialize)]
struct SearchPackage {
    name: String,
}

#[derive(Debug, Deserialize)]
struct Packument {
    #[serde(default)]
    time: BTreeMap<String, DateTime<Utc>>,
    #[serde(default)]
    versions: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    maintainers: Vec<Maintainer>,
    repository: Option<RepositoryField>,
}

#[derive(Debug, Deserialize)]
struct Maintainer {
    #[serde(default)]
    name: String,
}

/// npm's `repository` field is either a string or an object.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RepositoryField {
    Url { url: String },
    Plain(String),
}

#[derive(Debug, Deserialize)]
struct DownloadPoint {
    downloads: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_real_maintainer_search_response() {
        // The live response for maintainer:ducks, which has exactly one
        // package from 2016. A genuine zero for both reporting periods.
        let body = r#"{"total":1,"objects":[{"package":{"name":"practice-npm-package",
            "version":"1.0.3","date":"2016-10-14T00:00:00.000Z"}}]}"#;
        let resp: SearchResponse = serde_json::from_str(body).unwrap();
        assert_eq!(resp.total, 1);
        assert_eq!(resp.objects[0].package.name, "practice-npm-package");
    }

    #[test]
    fn a_maintainer_with_no_packages_parses_as_empty() {
        let body = r#"{"total":0,"objects":[]}"#;
        let resp: SearchResponse = serde_json::from_str(body).unwrap();
        assert!(resp.objects.is_empty());
    }

    #[test]
    fn the_time_map_becomes_version_events() {
        let body = r#"{
            "time":{"created":"2010-12-29T00:00:00.000Z",
                    "1.0.0":"2011-01-01T00:00:00.000Z",
                    "1.0.1":"2011-02-01T00:00:00.000Z",
                    "modified":"2026-01-01T00:00:00.000Z"},
            "versions":{"1.0.0":{},"1.0.1":{}},
            "maintainers":[{"name":"wesleytodd","email":"w@example.com"}],
            "repository":{"type":"git","url":"git+https://github.com/expressjs/express.git"}
        }"#;
        let p: Packument = serde_json::from_str(body).unwrap();
        let meta = parse_packument("express", p);

        // created and modified must not become versions.
        assert_eq!(meta.versions.len(), 2);
        assert!(meta.versions.iter().all(|v| v.version != "created"));
        assert_eq!(meta.owners, vec!["wesleytodd".to_string()]);
        assert_eq!(
            meta.declared_repo_slug(),
            Some(("expressjs".into(), "express".into()))
        );
    }

    #[test]
    fn a_version_missing_from_the_versions_map_is_marked_yanked() {
        let body = r#"{
            "time":{"1.0.0":"2026-01-01T00:00:00.000Z","1.0.1":"2026-02-01T00:00:00.000Z"},
            "versions":{"1.0.1":{}},
            "maintainers":[]
        }"#;
        let p: Packument = serde_json::from_str(body).unwrap();
        let meta = parse_packument("thing", p);
        let v100 = meta.versions.iter().find(|v| v.version == "1.0.0").unwrap();
        let v101 = meta.versions.iter().find(|v| v.version == "1.0.1").unwrap();
        assert!(v100.yanked, "unpublished version should be flagged");
        assert!(!v101.yanked);
    }

    #[test]
    fn repository_as_a_bare_string_is_accepted() {
        let body = r#"{"time":{},"versions":{},"maintainers":[],
            "repository":"https://github.com/ducks/thing"}"#;
        let p: Packument = serde_json::from_str(body).unwrap();
        let meta = parse_packument("thing", p);
        assert_eq!(
            meta.declared_repo_slug(),
            Some(("ducks".into(), "thing".into()))
        );
    }

    #[test]
    fn a_packument_with_no_repository_field_parses() {
        let body = r#"{"time":{},"versions":{},"maintainers":[]}"#;
        let p: Packument = serde_json::from_str(body).unwrap();
        let meta = parse_packument("thing", p);
        assert!(meta.declared_repository.is_none());
    }

    #[test]
    fn npm_versions_carry_no_publisher() {
        let body = r#"{"time":{"1.0.0":"2026-01-01T00:00:00.000Z"},
            "versions":{"1.0.0":{}},"maintainers":[{"name":"ducks"}]}"#;
        let p: Packument = serde_json::from_str(body).unwrap();
        let meta = parse_packument("thing", p);
        assert!(
            meta.versions[0].published_by.is_none(),
            "npm does not expose a per-version publisher"
        );
    }

    #[test]
    fn capabilities_note_the_weaker_attribution() {
        let caps = NpmAdapter::new(HttpClient::new("roi-test/0.1").unwrap()).capabilities();
        let notes = caps.attribution_notes.join(" ");
        assert!(notes.contains("not which maintainer"));
        assert!(caps.completeness_notes.join(" ").contains("date ranges"));
    }
}
