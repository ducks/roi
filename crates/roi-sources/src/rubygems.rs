//! RubyGems adapter.
//!
//! Sits between crates.io and npm in attribution strength. It offers an
//! owner-to-gems listing like crates.io, and full dated version history,
//! but records no per-version publisher, so attribution rests on gem
//! ownership rather than on who pushed a given version.
//!
//! Unlike every other registry in scope it marks prereleases natively
//! rather than leaving them to be inferred from the version string.

use chrono::{DateTime, Utc};
use roi_core::{EventKind, SourcePlatform};
use serde::Deserialize;

use crate::adapter::{AuthRequirement, HistoricalCoverage, SourceAdapter, SourceCapabilities};
use crate::http::{HttpClient, SourceError};
use crate::registry::{PackageMetadata, PackageVersion};

pub const API_BASE: &str = "https://rubygems.org/api/v1";

pub struct RubyGemsAdapter {
    http: HttpClient,
}

impl RubyGemsAdapter {
    pub fn new(http: HttpClient) -> Self {
        Self { http }
    }

    /// Gems owned by an account.
    ///
    /// Returns an empty list rather than a 404 for an account with no
    /// gems, which is a genuine observed zero.
    pub async fn gems_for_owner(&self, login: &str) -> Result<Vec<GemSummary>, SourceError> {
        let url = format!("{API_BASE}/owners/{login}/gems.json");
        let gems: Vec<ApiGem> = self.http.get_json(&url).await?;
        Ok(gems
            .into_iter()
            .map(|g| GemSummary {
                repository: g.best_repository(),
                name: g.name,
                downloads: g.downloads,
            })
            .collect())
    }

    /// Full version history for one gem.
    pub async fn gem_versions(&self, name: &str) -> Result<PackageMetadata, SourceError> {
        // Two calls: the gem detail carries the repository link, and the
        // versions endpoint carries the dated history. Neither alone has
        // both.
        let detail: ApiGem = self
            .http
            .get_json(&format!("{API_BASE}/gems/{name}.json"))
            .await?;
        let versions: Vec<ApiVersion> = self
            .http
            .get_json(&format!("{API_BASE}/versions/{name}.json"))
            .await?;

        Ok(parse_gem(name, detail, versions))
    }
}

impl SourceAdapter for RubyGemsAdapter {
    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities {
            platform: SourcePlatform::RubyGems,
            auth: AuthRequirement::None,
            historical: HistoricalCoverage::Complete,
            event_kinds: vec![
                EventKind::PackageFirstPublished,
                EventKind::PackageVersionPublished,
            ],
            rate_limit: "no documented hard limit on the public API; requests are paced as a \
                         courtesy and a descriptive User-Agent is sent"
                .into(),
            pagination: "none; an owner's gems and a gem's versions each return in one \
                         response"
                .into(),
            completeness_notes: vec![
                "version history is complete, with created_at per version".into(),
                "prerelease status is reported natively rather than inferred from the version \
                 string, which is stronger than the other registries in scope"
                    .into(),
                "download counts are lifetime totals, so they describe collection time and \
                 cannot be attributed to a reporting period"
                    .into(),
                "a yanked version disappears from the versions listing entirely, so yanks \
                 cannot be counted"
                    .into(),
            ],
            attribution_notes: vec![
                "the owner listing establishes which gems an account owns, but no per-version \
                 publisher is recorded, so attribution is weaker than crates.io and comparable \
                 to npm"
                    .into(),
                "ownership reflects current owners, not owners at the time of a past \
                 publication"
                    .into(),
                "source_code_uri is preferred over homepage_uri, since a homepage is often a \
                 documentation site rather than a repository"
                    .into(),
            ],
            freshness: "updated on push".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GemSummary {
    pub name: String,
    pub repository: Option<String>,
    pub downloads: Option<u64>,
}

fn parse_gem(name: &str, detail: ApiGem, versions: Vec<ApiVersion>) -> PackageMetadata {
    PackageMetadata {
        platform: SourcePlatform::RubyGems,
        name: name.to_string(),
        declared_repository: detail.best_repository(),
        owners: Vec::new(),
        versions: versions
            .into_iter()
            .map(|v| PackageVersion {
                package: name.to_string(),
                version: v.number,
                published_at: v.created_at,
                // A yanked version is removed from the listing, so
                // anything present is live. Reporting false here is
                // accurate rather than an assumption.
                yanked: false,
                published_by: None,
                downloads: v.downloads_count,
                // RubyGems states prerelease status directly, so the
                // string heuristic used elsewhere is not needed here.
                prerelease_override: Some(v.prerelease),
            })
            .collect(),
    }
}

// ---- Wire types --------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ApiGem {
    #[serde(default)]
    name: String,
    #[serde(default)]
    source_code_uri: Option<String>,
    #[serde(default)]
    homepage_uri: Option<String>,
    #[serde(default)]
    downloads: Option<u64>,
}

impl ApiGem {
    /// The most repository-like URL the gem declares.
    ///
    /// `source_code_uri` is preferred; `homepage_uri` is accepted only
    /// when it parses as a repository, because a homepage is usually a
    /// documentation site. Rails declares a docs homepage and a real
    /// source URI, which is exactly this case.
    fn best_repository(&self) -> Option<String> {
        self.source_code_uri
            .as_deref()
            .filter(|u| crate::registry::normalize_repo_url(u).is_some())
            .or_else(|| {
                self.homepage_uri
                    .as_deref()
                    .filter(|u| crate::registry::normalize_repo_url(u).is_some())
            })
            .map(|s| s.to_string())
    }
}

#[derive(Debug, Deserialize)]
struct ApiVersion {
    number: String,
    created_at: DateTime<Utc>,
    #[serde(default)]
    downloads_count: Option<u64>,
    /// RubyGems reports this natively, which is more reliable than
    /// inferring it from the version string.
    #[serde(default)]
    prerelease: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_real_owner_listing() {
        // Shape captured from the live API.
        let body = r#"[
            {"name":"zomg","source_code_uri":null,"homepage_uri":null,"downloads":12345},
            {"name":"yoda","source_code_uri":"https://github.com/tenderlove/yoda",
             "homepage_uri":null,"downloads":999}
        ]"#;
        let gems: Vec<ApiGem> = serde_json::from_str(body).unwrap();
        assert_eq!(gems.len(), 2);
        assert!(gems[0].best_repository().is_none());
        assert_eq!(
            gems[1].best_repository().as_deref(),
            Some("https://github.com/tenderlove/yoda")
        );
    }

    #[test]
    fn an_owner_with_no_gems_parses_as_an_empty_list() {
        // Verified live: an owner with no gems returns [] with HTTP 200,
        // which is an observed zero rather than an error.
        let gems: Vec<ApiGem> = serde_json::from_str("[]").unwrap();
        assert!(gems.is_empty());
    }

    #[test]
    fn parses_real_version_history() {
        // Captured from the live rails response.
        let body = r#"[
            {"number":"8.1.4.1","created_at":"2026-11-04T00:00:00.000Z",
             "downloads_count":7926996,"prerelease":false},
            {"number":"8.1.4","created_at":"2026-09-24T00:00:00.000Z",
             "downloads_count":5097953,"prerelease":false}
        ]"#;
        let versions: Vec<ApiVersion> = serde_json::from_str(body).unwrap();
        assert_eq!(versions.len(), 2);

        let detail: ApiGem = serde_json::from_str(
            r#"{"name":"rails",
                "source_code_uri":"https://github.com/rails/rails/tree/v8.1.4.1",
                "homepage_uri":"https://rubyonrails.org","downloads":829589306}"#,
        )
        .unwrap();

        let meta = parse_gem("rails", detail, versions);
        assert_eq!(meta.platform, SourcePlatform::RubyGems);
        assert_eq!(meta.versions.len(), 2);
        // The deep source URI still normalizes to the repository.
        assert_eq!(
            meta.declared_repo_slug(),
            Some(("rails".into(), "rails".into()))
        );
        assert_eq!(
            meta.first_published_at().unwrap().to_rfc3339(),
            "2026-09-24T00:00:00+00:00"
        );
    }

    #[test]
    fn a_source_uri_is_preferred_over_a_documentation_homepage() {
        // Rails declares both. The homepage is docs, not a repository.
        let detail: ApiGem = serde_json::from_str(
            r#"{"name":"rails","source_code_uri":"https://github.com/rails/rails",
                "homepage_uri":"https://rubyonrails.org"}"#,
        )
        .unwrap();
        assert_eq!(
            detail.best_repository().as_deref(),
            Some("https://github.com/rails/rails")
        );
    }

    #[test]
    fn a_homepage_that_is_a_repository_is_accepted_as_a_fallback() {
        let detail: ApiGem = serde_json::from_str(
            r#"{"name":"x","source_code_uri":null,
                "homepage_uri":"https://github.com/ducks/x"}"#,
        )
        .unwrap();
        assert_eq!(
            detail.best_repository().as_deref(),
            Some("https://github.com/ducks/x")
        );
    }

    #[test]
    fn a_non_repository_homepage_is_not_mistaken_for_one() {
        let detail: ApiGem = serde_json::from_str(
            r#"{"name":"x","source_code_uri":null,"homepage_uri":"https://example.com"}"#,
        )
        .unwrap();
        assert!(detail.best_repository().is_none());
    }

    #[test]
    fn versions_carry_no_publisher_so_attribution_rests_on_ownership() {
        let versions: Vec<ApiVersion> = serde_json::from_str(
            r#"[{"number":"1.0.0","created_at":"2026-01-01T00:00:00.000Z","prerelease":false}]"#,
        )
        .unwrap();
        let detail: ApiGem = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        let meta = parse_gem("x", detail, versions);
        assert!(meta.versions[0].published_by.is_none());
    }

    #[test]
    fn a_version_with_no_download_count_parses() {
        let versions: Vec<ApiVersion> =
            serde_json::from_str(r#"[{"number":"1.0.0","created_at":"2026-01-01T00:00:00.000Z"}]"#)
                .unwrap();
        assert!(versions[0].downloads_count.is_none());
        assert!(!versions[0].prerelease);
    }

    #[test]
    fn capabilities_disclose_that_yanks_cannot_be_counted() {
        let caps = RubyGemsAdapter::new(HttpClient::new("roi-test/0.1").unwrap()).capabilities();
        assert_eq!(caps.platform, SourcePlatform::RubyGems);
        assert_eq!(caps.auth, AuthRequirement::None);
        let notes = caps.completeness_notes.join(" ");
        assert!(notes.contains("yanked version disappears"));
        assert!(notes.contains("lifetime totals"));
        assert!(
            caps.attribution_notes
                .join(" ")
                .contains("no per-version publisher")
        );
    }
}
