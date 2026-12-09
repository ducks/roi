//! crates.io adapter.
//!
//! The strongest registry adapter in scope, because crates.io is the only
//! one that records who published each individual version. It also asserts
//! a GitHub link with a numeric user id, which is verifiable rather than a
//! username coincidence.

use chrono::{DateTime, Utc};
use roi_core::{EventKind, SourcePlatform};
use serde::Deserialize;

use crate::adapter::{AuthRequirement, HistoricalCoverage, SourceAdapter, SourceCapabilities};
use crate::http::{HttpClient, SourceError};
use crate::registry::{PackageMetadata, PackageVersion};

pub const API_BASE: &str = "https://crates.io/api/v1";

pub struct CratesIoAdapter {
    http: HttpClient,
}

/// A crates.io account, carrying the GitHub link it asserts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CratesIoUser {
    pub id: u64,
    pub login: String,
    /// crates.io's own claim that this account corresponds to the GitHub
    /// account of the same name.
    pub github_username_matches: bool,
    /// GitHub numeric user id, recovered from the avatar URL. This is what
    /// makes the asserted link checkable rather than a name match.
    pub github_user_id: Option<String>,
}

impl CratesIoAdapter {
    pub fn new(http: HttpClient) -> Self {
        Self { http }
    }

    /// Look up an account by login.
    pub async fn user(&self, login: &str) -> Result<CratesIoUser, SourceError> {
        let url = format!("{API_BASE}/users/{login}");
        let resp: UserResponse = self.http.get_json(&url).await?;
        Ok(parse_user(resp.user))
    }

    /// Crates owned by an account.
    pub async fn crates_for_user(&self, user_id: u64) -> Result<Vec<CrateSummary>, SourceError> {
        let mut out = Vec::new();
        let mut page = 1;
        loop {
            let url = format!("{API_BASE}/crates?user_id={user_id}&per_page=100&page={page}");
            let resp: CratesResponse = self.http.get_json(&url).await?;
            let got = resp.crates.len();
            out.extend(resp.crates.into_iter().map(|c| CrateSummary {
                name: c.name,
                repository: c.repository,
                created_at: c.created_at,
            }));
            // Stop when the page was not full or the declared total is met.
            if got < 100 || out.len() as u64 >= resp.meta.total {
                break;
            }
            page += 1;
            if page > 50 {
                break;
            }
        }
        Ok(out)
    }

    /// Full version history for one crate, including per-version publisher.
    pub async fn crate_versions(&self, name: &str) -> Result<PackageMetadata, SourceError> {
        let url = format!("{API_BASE}/crates/{name}");
        let resp: CrateDetailResponse = self.http.get_json(&url).await?;
        Ok(parse_crate_detail(name, resp))
    }
}

impl SourceAdapter for CratesIoAdapter {
    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities {
            platform: SourcePlatform::CratesIo,
            auth: AuthRequirement::None,
            historical: HistoricalCoverage::Complete,
            event_kinds: vec![
                EventKind::PackageFirstPublished,
                EventKind::PackageVersionPublished,
            ],
            rate_limit: "no documented hard limit; a descriptive User-Agent is mandatory and \
                         roughly 1 request per second is the stated courtesy limit"
                .into(),
            pagination: "page and per_page up to 100 on the crates listing".into(),
            completeness_notes: vec![
                "version history is complete, with created_at per version".into(),
                "download counts are lifetime totals per version with no historical series, \
                 so they describe collection time and cannot be attributed to a period"
                    .into(),
                "the yanked flag reflects status at collection time, not at publication".into(),
            ],
            attribution_notes: vec![
                "published_by names the account that published each version, which is the \
                 strongest per-version attribution available from any registry in scope"
                    .into(),
                "github_username_matches with a numeric GitHub user id recovered from the \
                 avatar URL makes the forge link verifiable"
                    .into(),
                "some crates declare no repository, so they are reachable only through \
                 registry ownership"
                    .into(),
            ],
            freshness: "updated on publication".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrateSummary {
    pub name: String,
    pub repository: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
}

/// Recover the GitHub numeric user id from a crates.io avatar URL.
///
/// crates.io serves avatars from `avatars.githubusercontent.com/u/<id>`,
/// so the id is available even though the API does not expose it directly.
pub fn github_id_from_avatar(avatar: &str) -> Option<String> {
    let after = avatar.split("githubusercontent.com/u/").nth(1)?;
    let id: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    if id.is_empty() { None } else { Some(id) }
}

fn parse_user(u: ApiUser) -> CratesIoUser {
    CratesIoUser {
        id: u.id,
        login: u.login,
        github_username_matches: u.github_username_matches.unwrap_or(false),
        github_user_id: u.avatar.as_deref().and_then(github_id_from_avatar),
    }
}

fn parse_crate_detail(name: &str, resp: CrateDetailResponse) -> PackageMetadata {
    let versions = resp
        .versions
        .into_iter()
        .map(|v| PackageVersion {
            package: name.to_string(),
            version: v.num,
            published_at: v.created_at,
            yanked: v.yanked,
            published_by: v.published_by.and_then(|p| p.login),
            downloads: Some(v.downloads),
            prerelease_override: None,
        })
        .collect();

    PackageMetadata {
        platform: SourcePlatform::CratesIo,
        name: name.to_string(),
        declared_repository: resp.krate.repository.filter(|r| !r.trim().is_empty()),
        owners: Vec::new(),
        versions,
    }
}

// ---- Wire types --------------------------------------------------------

#[derive(Debug, Deserialize)]
struct UserResponse {
    user: ApiUser,
}

#[derive(Debug, Deserialize)]
struct ApiUser {
    id: u64,
    login: String,
    avatar: Option<String>,
    github_username_matches: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct CratesResponse {
    crates: Vec<ApiCrate>,
    meta: CratesMeta,
}

#[derive(Debug, Deserialize)]
struct CratesMeta {
    total: u64,
}

#[derive(Debug, Deserialize)]
struct ApiCrate {
    name: String,
    repository: Option<String>,
    created_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
struct CrateDetailResponse {
    #[serde(rename = "crate")]
    krate: ApiCrate,
    versions: Vec<ApiVersion>,
}

#[derive(Debug, Deserialize)]
struct ApiVersion {
    num: String,
    created_at: DateTime<Utc>,
    yanked: bool,
    downloads: u64,
    published_by: Option<ApiPublisher>,
}

#[derive(Debug, Deserialize)]
struct ApiPublisher {
    login: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_real_user_response() {
        // Captured verbatim from the live API.
        let body = r#"{"user":{"id":4812,"login":"ducks","name":null,
            "avatar":"https://avatars.githubusercontent.com/u/868959?v=4",
            "url":"https://github.com/ducks","github_username_matches":true,
            "created_at":"2011-06-23T00:12:50Z"}}"#;
        let resp: UserResponse = serde_json::from_str(body).unwrap();
        let user = parse_user(resp.user);
        assert_eq!(user.id, 4812);
        assert_eq!(user.login, "ducks");
        assert!(user.github_username_matches);
        assert_eq!(user.github_user_id.as_deref(), Some("868959"));
    }

    #[test]
    fn recovers_the_github_id_from_an_avatar_url() {
        assert_eq!(
            github_id_from_avatar("https://avatars.githubusercontent.com/u/868959?v=4").as_deref(),
            Some("868959")
        );
        assert_eq!(
            github_id_from_avatar("https://avatars.githubusercontent.com/u/1").as_deref(),
            Some("1")
        );
        // A non-GitHub avatar yields nothing rather than a bogus id.
        assert!(github_id_from_avatar("https://example.com/avatar.png").is_none());
        assert!(github_id_from_avatar("https://avatars.githubusercontent.com/u/abc").is_none());
    }

    #[test]
    fn parses_the_real_crates_listing() {
        let body = r#"{"crates":[
            {"name":"jobl","repository":"https://github.com/ducks/jobl","created_at":"2025-12-14T00:00:00Z"},
            {"name":"claux","repository":null,"created_at":"2026-04-02T00:00:00Z"}
        ],"meta":{"total":2}}"#;
        let resp: CratesResponse = serde_json::from_str(body).unwrap();
        assert_eq!(resp.meta.total, 2);
        assert_eq!(resp.crates[0].name, "jobl");
        // The null repository must survive as None, not become an error.
        assert!(resp.crates[1].repository.is_none());
    }

    #[test]
    fn parses_the_real_version_history_with_publishers() {
        // Shape captured from the live crates.io response for jobl.
        let body = r#"{"crate":{"name":"jobl","repository":"https://github.com/ducks/jobl","created_at":null},
            "versions":[
              {"num":"20251215.0.0","created_at":"2025-12-15T00:00:00Z","yanked":false,
               "downloads":499,"published_by":{"login":"ducks"}},
              {"num":"20251214.0.2","created_at":"2025-12-15T00:00:00Z","yanked":false,
               "downloads":28,"published_by":{"login":"ducks"}},
              {"num":"20251214.0.1","created_at":"2025-12-14T00:00:00Z","yanked":false,
               "downloads":30,"published_by":{"login":"ducks"}}
            ]}"#;
        let resp: CrateDetailResponse = serde_json::from_str(body).unwrap();
        let meta = parse_crate_detail("jobl", resp);

        assert_eq!(meta.versions.len(), 3);
        assert_eq!(meta.platform, SourcePlatform::CratesIo);
        assert_eq!(
            meta.versions[0].published_by.as_deref(),
            Some("ducks"),
            "per-version publisher is the key attribution signal"
        );
        assert_eq!(
            meta.declared_repo_slug(),
            Some(("ducks".into(), "jobl".into()))
        );
        // First publication is the earliest, not the first in list order.
        assert_eq!(
            meta.first_published_at().unwrap().to_rfc3339(),
            "2025-12-14T00:00:00+00:00"
        );
    }

    #[test]
    fn an_empty_repository_string_is_treated_as_absent() {
        let body = r#"{"crate":{"name":"x","repository":"   ","created_at":null},"versions":[]}"#;
        let resp: CrateDetailResponse = serde_json::from_str(body).unwrap();
        let meta = parse_crate_detail("x", resp);
        assert!(meta.declared_repository.is_none());
    }

    #[test]
    fn a_version_published_without_a_publisher_record_parses() {
        // Older crates.io versions predate publisher tracking.
        let body = r#"{"crate":{"name":"old","repository":null,"created_at":null},
            "versions":[{"num":"0.1.0","created_at":"2016-01-01T00:00:00Z","yanked":false,
                         "downloads":5,"published_by":null}]}"#;
        let resp: CrateDetailResponse = serde_json::from_str(body).unwrap();
        let meta = parse_crate_detail("old", resp);
        assert!(meta.versions[0].published_by.is_none());
    }

    #[test]
    fn yanked_versions_are_preserved() {
        let body = r#"{"crate":{"name":"y","repository":null,"created_at":null},
            "versions":[{"num":"0.1.0","created_at":"2026-01-01T00:00:00Z","yanked":true,
                         "downloads":5,"published_by":{"login":"ducks"}}]}"#;
        let resp: CrateDetailResponse = serde_json::from_str(body).unwrap();
        let meta = parse_crate_detail("y", resp);
        assert!(meta.versions[0].yanked);
    }

    #[test]
    fn capabilities_declare_downloads_as_non_historical() {
        let caps = CratesIoAdapter::new(HttpClient::new("roi-test/0.1").unwrap()).capabilities();
        assert_eq!(caps.auth, AuthRequirement::None);
        let notes = caps.completeness_notes.join(" ");
        assert!(notes.contains("lifetime"));
        assert!(notes.contains("cannot be attributed to a period"));
    }
}
