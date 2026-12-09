//! Shared HTTP client: timeouts, bounded retries, rate-limit handling and
//! SSRF protection.
//!
//! All adapters go through this so policy lives in one place. Registry
//! metadata is untrusted input, and a package can declare any URL it likes,
//! so [`validate_outbound_url`] gates anything derived from fetched data.

use std::time::Duration;

use serde::de::DeserializeOwned;

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("http error: {0}")]
    Http(String),
    #[error("rate limited; retry after {0:?}")]
    RateLimited(Option<Duration>),
    #[error("not found")]
    NotFound,
    #[error("decode error: {0}")]
    Decode(String),
    #[error("blocked url: {0}")]
    BlockedUrl(String),
    #[error("authentication required or invalid")]
    Unauthorized,
    #[error("giving up after {attempts} attempts: {last}")]
    Exhausted { attempts: u32, last: String },
}

/// Why a URL was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlRejection {
    NotHttp,
    NoHost,
    /// Resolves to a loopback, link-local or private range, or names one.
    PrivateAddress,
    /// Credentials embedded in the URL.
    EmbeddedCredentials,
}

impl UrlRejection {
    pub fn reason(&self) -> &'static str {
        match self {
            UrlRejection::NotHttp => "scheme must be http or https",
            UrlRejection::NoHost => "url has no host",
            UrlRejection::PrivateAddress => "host is a private or loopback address",
            UrlRejection::EmbeddedCredentials => "url contains embedded credentials",
        }
    }
}

/// Check a URL before fetching it.
///
/// Applied to any URL that came from fetched data rather than from ROI's own
/// configuration. A crate's `repository` field is attacker-controlled in the
/// general case, so following it unchecked would let a published package
/// make ROI issue requests into the host's private network.
pub fn validate_outbound_url(raw: &str) -> Result<url::Url, UrlRejection> {
    let parsed = url::Url::parse(raw).map_err(|_| UrlRejection::NoHost)?;

    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(UrlRejection::NotHttp);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(UrlRejection::EmbeddedCredentials);
    }

    let host = parsed.host_str().ok_or(UrlRejection::NoHost)?;
    if is_private_host(host) {
        return Err(UrlRejection::PrivateAddress);
    }
    Ok(parsed)
}

/// Whether a host names a private, loopback or metadata address.
///
/// Literal IPs are checked numerically. Hostnames are checked against
/// known-local names only; a hostname that resolves to a private address at
/// request time cannot be caught here, so callers that follow fetched URLs
/// should also restrict by allowlist where practical.
fn is_private_host(host: &str) -> bool {
    let h = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();

    if h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
    {
        return true;
    }

    if let Ok(v4) = h.parse::<std::net::Ipv4Addr>() {
        return v4.is_loopback()
            || v4.is_private()
            || v4.is_link_local()
            || v4.is_unspecified()
            || v4.is_broadcast()
            || v4.is_documentation()
            // 100.64.0.0/10 carrier-grade NAT.
            || (v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]))
            // 169.254.169.254 is the cloud metadata endpoint, covered by
            // is_link_local, but 0.0.0.0/8 is not.
            || v4.octets()[0] == 0;
    }

    if let Ok(v6) = h.parse::<std::net::Ipv6Addr>() {
        if v6.is_loopback() || v6.is_unspecified() {
            return true;
        }
        let seg = v6.segments();
        // fc00::/7 unique local, fe80::/10 link local.
        if (seg[0] & 0xfe00) == 0xfc00 || (seg[0] & 0xffc0) == 0xfe80 {
            return true;
        }
        // IPv4-mapped, e.g. ::ffff:127.0.0.1.
        if let Some(v4) = v6.to_ipv4_mapped() {
            return v4.is_loopback() || v4.is_private() || v4.is_link_local();
        }
        return false;
    }

    false
}

/// HTTP client with a shared retry and rate-limit policy.
pub struct HttpClient {
    inner: reqwest::Client,
    user_agent: String,
    max_retries: u32,
}

impl HttpClient {
    /// A descriptive User-Agent is mandatory: crates.io rejects requests
    /// without one, and it is a condition of several registries' terms.
    pub fn new(user_agent: impl Into<String>) -> Result<Self, SourceError> {
        let user_agent = user_agent.into();
        let inner = reqwest::Client::builder()
            .user_agent(&user_agent)
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            // Redirects are limited because each hop is a fresh chance to
            // be sent somewhere unintended.
            .redirect(reqwest::redirect::Policy::limited(3))
            .build()
            .map_err(|e| SourceError::Http(e.to_string()))?;
        Ok(Self {
            inner,
            user_agent,
            max_retries: 4,
        })
    }

    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    pub fn with_max_retries(mut self, n: u32) -> Self {
        self.max_retries = n;
        self
    }

    /// GET and deserialize, retrying transient failures with exponential
    /// backoff. 404 returns `NotFound` immediately, because a missing
    /// package is an answer rather than an error to retry.
    pub async fn get_json<T: DeserializeOwned>(&self, url: &str) -> Result<T, SourceError> {
        let body = self.get_text(url).await?;
        serde_json::from_str(&body).map_err(|e| SourceError::Decode(e.to_string()))
    }

    pub async fn get_text(&self, url: &str) -> Result<String, SourceError> {
        let mut last = String::new();
        for attempt in 0..=self.max_retries {
            if attempt > 0 {
                tokio::time::sleep(backoff_delay(attempt)).await;
            }
            match self.inner.get(url).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        return resp
                            .text()
                            .await
                            .map_err(|e| SourceError::Decode(e.to_string()));
                    }
                    if status == reqwest::StatusCode::NOT_FOUND {
                        return Err(SourceError::NotFound);
                    }
                    if status == reqwest::StatusCode::UNAUTHORIZED
                        || status == reqwest::StatusCode::FORBIDDEN
                    {
                        // 403 from GitHub may be a rate limit rather than
                        // an auth problem; the header distinguishes them.
                        if let Some(d) = retry_after(resp.headers()) {
                            last = format!("rate limited ({status})");
                            if attempt < self.max_retries {
                                tokio::time::sleep(d.min(Duration::from_secs(60))).await;
                                continue;
                            }
                            return Err(SourceError::RateLimited(Some(d)));
                        }
                        return Err(SourceError::Unauthorized);
                    }
                    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                        let d = retry_after(resp.headers());
                        last = "429 Too Many Requests".into();
                        if attempt < self.max_retries {
                            tokio::time::sleep(
                                d.unwrap_or_else(|| backoff_delay(attempt + 1))
                                    .min(Duration::from_secs(60)),
                            )
                            .await;
                            continue;
                        }
                        return Err(SourceError::RateLimited(d));
                    }
                    // 5xx is worth retrying; other 4xx is not.
                    if !status.is_server_error() {
                        return Err(SourceError::Http(format!("{status}")));
                    }
                    last = format!("{status}");
                }
                Err(e) => last = e.to_string(),
            }
        }
        Err(SourceError::Exhausted {
            attempts: self.max_retries + 1,
            last,
        })
    }

    /// POST a JSON body, used for GraphQL. Takes a bearer token.
    pub async fn post_json<T: DeserializeOwned>(
        &self,
        url: &str,
        token: &str,
        body: &serde_json::Value,
    ) -> Result<T, SourceError> {
        let mut last = String::new();
        for attempt in 0..=self.max_retries {
            if attempt > 0 {
                tokio::time::sleep(backoff_delay(attempt)).await;
            }
            let resp = self
                .inner
                .post(url)
                .bearer_auth(token)
                .json(body)
                .send()
                .await;

            match resp {
                Ok(r) => {
                    let status = r.status();
                    if status.is_success() {
                        let text = r
                            .text()
                            .await
                            .map_err(|e| SourceError::Decode(e.to_string()))?;
                        return serde_json::from_str(&text).map_err(|e| {
                            SourceError::Decode(format!("{e}: {}", truncate(&text, 200)))
                        });
                    }
                    if status == reqwest::StatusCode::UNAUTHORIZED {
                        return Err(SourceError::Unauthorized);
                    }
                    if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                        || status == reqwest::StatusCode::FORBIDDEN
                    {
                        let d = retry_after(r.headers());
                        last = format!("rate limited ({status})");
                        if attempt < self.max_retries {
                            tokio::time::sleep(
                                d.unwrap_or_else(|| backoff_delay(attempt + 1))
                                    .min(Duration::from_secs(60)),
                            )
                            .await;
                            continue;
                        }
                        return Err(SourceError::RateLimited(d));
                    }
                    if !status.is_server_error() {
                        return Err(SourceError::Http(format!("{status}")));
                    }
                    last = format!("{status}");
                }
                Err(e) => last = e.to_string(),
            }
        }
        Err(SourceError::Exhausted {
            attempts: self.max_retries + 1,
            last,
        })
    }
}

/// Exponential backoff: 1s, 2s, 4s, 8s, capped at 30s.
fn backoff_delay(attempt: u32) -> Duration {
    Duration::from_secs((1u64 << attempt.min(5)).min(30))
}

/// Read a retry delay from `Retry-After` or GitHub's rate-limit reset.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    if let Some(v) = headers.get("retry-after").and_then(|v| v.to_str().ok())
        && let Ok(secs) = v.parse::<u64>()
    {
        return Some(Duration::from_secs(secs));
    }
    // GitHub sends x-ratelimit-reset as a unix timestamp, and signals a
    // secondary limit with remaining=0.
    let remaining = headers
        .get("x-ratelimit-remaining")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if remaining == Some(0)
        && let Some(reset) = headers
            .get("x-ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<i64>().ok())
    {
        let now = chrono::Utc::now().timestamp();
        if reset > now {
            return Some(Duration::from_secs((reset - now) as u64));
        }
    }
    None
}

fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        format!("{}...", &s[..n])
    }
}

/// Redact anything token-shaped before logging.
///
/// Applied to error text because an error body can echo a request header.
pub fn redact_secrets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for word in s.split_inclusive(char::is_whitespace) {
        let trimmed = word.trim();
        let looks_secret = trimmed.starts_with("gh")
            && trimmed.len() > 20
            && trimmed[2..3].chars().all(|c| "pousr".contains(c))
            || trimmed.starts_with("Bearer ")
            || (trimmed.len() > 32
                && trimmed
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_'));
        if looks_secret {
            out.push_str("[redacted]");
            if word.ends_with(char::is_whitespace) {
                out.push(' ');
            }
        } else {
            out.push_str(word);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_registry_urls_are_allowed() {
        for url in [
            "https://crates.io/api/v1/crates/jobl",
            "https://registry.npmjs.org/express",
            "https://pypi.org/pypi/requests/json",
            "https://api.github.com/graphql",
        ] {
            assert!(
                validate_outbound_url(url).is_ok(),
                "{url} should be allowed"
            );
        }
    }

    #[test]
    fn loopback_and_private_addresses_are_blocked() {
        for url in [
            "http://127.0.0.1/admin",
            "http://localhost:8080/",
            "http://10.0.0.5/",
            "http://192.168.1.1/",
            "http://172.16.0.1/",
            "http://[::1]/",
            "http://0.0.0.0/",
            "http://box.local/",
            "http://svc.internal/v1",
        ] {
            assert_eq!(
                validate_outbound_url(url).unwrap_err(),
                UrlRejection::PrivateAddress,
                "{url} must be blocked"
            );
        }
    }

    #[test]
    fn cloud_metadata_endpoint_is_blocked() {
        // A package declaring this URL must not be able to make ROI read
        // instance credentials.
        assert_eq!(
            validate_outbound_url("http://169.254.169.254/latest/meta-data/").unwrap_err(),
            UrlRejection::PrivateAddress
        );
    }

    #[test]
    fn ipv4_mapped_ipv6_loopback_is_blocked() {
        assert_eq!(
            validate_outbound_url("http://[::ffff:127.0.0.1]/").unwrap_err(),
            UrlRejection::PrivateAddress
        );
    }

    #[test]
    fn carrier_grade_nat_range_is_blocked() {
        assert_eq!(
            validate_outbound_url("http://100.64.0.1/").unwrap_err(),
            UrlRejection::PrivateAddress
        );
        // 100.128.0.0 is outside the CGNAT block and public.
        assert!(validate_outbound_url("http://100.128.0.1/").is_ok());
    }

    #[test]
    fn non_http_schemes_are_blocked() {
        for url in [
            "file:///etc/passwd",
            "gopher://example.com/",
            "ftp://example.com/",
        ] {
            assert_eq!(
                validate_outbound_url(url).unwrap_err(),
                UrlRejection::NotHttp,
                "{url} must be blocked"
            );
        }
    }

    #[test]
    fn embedded_credentials_are_blocked() {
        assert_eq!(
            validate_outbound_url("https://user:pass@example.com/").unwrap_err(),
            UrlRejection::EmbeddedCredentials
        );
    }

    #[test]
    fn backoff_grows_then_caps() {
        assert_eq!(backoff_delay(1), Duration::from_secs(2));
        assert_eq!(backoff_delay(2), Duration::from_secs(4));
        assert_eq!(backoff_delay(3), Duration::from_secs(8));
        assert_eq!(backoff_delay(9), Duration::from_secs(30));
    }

    #[test]
    fn retry_after_header_is_honoured() {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert("retry-after", "42".parse().unwrap());
        assert_eq!(retry_after(&h), Some(Duration::from_secs(42)));
    }

    #[test]
    fn github_ratelimit_reset_is_honoured_when_exhausted() {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert("x-ratelimit-remaining", "0".parse().unwrap());
        let reset = chrono::Utc::now().timestamp() + 120;
        h.insert("x-ratelimit-reset", reset.to_string().parse().unwrap());
        let d = retry_after(&h).unwrap();
        assert!(d.as_secs() > 100 && d.as_secs() <= 120);
    }

    #[test]
    fn remaining_requests_means_no_wait() {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert("x-ratelimit-remaining", "4999".parse().unwrap());
        h.insert("x-ratelimit-reset", "99999999999".parse().unwrap());
        assert_eq!(retry_after(&h), None);
    }

    #[test]
    fn tokens_are_redacted_from_log_text() {
        let msg = "request failed with token ghp_abcdefghijklmnopqrstuvwxyz012345 attached";
        let out = redact_secrets(msg);
        assert!(!out.contains("ghp_abcdefghijklmnopqrstuvwxyz012345"));
        assert!(out.contains("[redacted]"));
    }

    #[test]
    fn ordinary_words_survive_redaction() {
        let out = redact_secrets("collected 28 crates for ducks");
        assert_eq!(out, "collected 28 crates for ducks");
    }
}
