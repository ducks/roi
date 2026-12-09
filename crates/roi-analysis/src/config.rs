//! External configuration.
//!
//! Every name, endpoint, default and mapping lives here rather than in
//! code, so changing which account or which sources a deployment analyses
//! does not require rebuilding. No account is hardcoded in the application.

use std::path::Path;

use anyhow::{Context, Result};
use roi_identity::IdentityOverrides;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Database location.
    pub database: String,
    /// User-Agent sent to every source. Required by crates.io.
    pub user_agent: String,
    /// Which sources to collect from, by slug.
    pub sources: Vec<String>,
    /// Default baseline and comparison years.
    pub default_baseline: i32,
    pub default_comparison: i32,
    /// Bounded concurrency for per-repository collection.
    pub max_concurrency: usize,
    /// Minimum non-bot commits for a pre-existing project to count as
    /// actively maintained. A documented threshold, not a magic number.
    pub maintenance_commit_threshold: u32,
    /// Minimum share of repository bytes for a language to count as used.
    pub language_byte_threshold: f64,
    /// Explicit identity mappings.
    pub identity: IdentityOverrides,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            database: "roi.db".into(),
            user_agent: "roi/0.1 (+https://github.com/ducks/roi)".into(),
            sources: vec![
                "github".into(),
                "crates.io".into(),
                "npm".into(),
                "pypi".into(),
                "rubygems".into(),
            ],
            default_baseline: 2025,
            default_comparison: 2026,
            max_concurrency: 4,
            maintenance_commit_threshold: 3,
            language_byte_threshold: 0.05,
            identity: IdentityOverrides::default(),
        }
    }
}

impl Config {
    /// Load configuration, falling back to defaults when the file is absent.
    ///
    /// A missing config is not an error: ROI must be usable with no setup
    /// beyond a token.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config at {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing config at {}", path.display()))
    }

    pub fn enables(&self, slug: &str) -> bool {
        self.sources.iter().any(|s| s.eq_ignore_ascii_case(slug))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_enable_the_mvp_sources() {
        let c = Config::default();
        assert!(c.enables("github"));
        assert!(c.enables("crates.io"));
        assert!(c.enables("npm"));
        assert!(c.enables("pypi"));
        assert!(c.enables("rubygems"));
        assert!(!c.enables("hex"));
    }

    #[test]
    fn a_missing_config_file_yields_defaults_rather_than_an_error() {
        let c = Config::load(Path::new("/nonexistent/roi.toml")).unwrap();
        assert_eq!(c.default_comparison, 2026);
    }

    #[test]
    fn partial_config_merges_over_defaults() {
        let toml = r#"
database = "custom.db"
sources = ["github"]
"#;
        let c: Config = toml::from_str(toml).unwrap();
        assert_eq!(c.database, "custom.db");
        assert!(c.enables("github"));
        assert!(!c.enables("npm"));
        // Unset fields keep their defaults.
        assert_eq!(c.maintenance_commit_threshold, 3);
        assert!(c.user_agent.contains("roi"));
    }

    #[test]
    fn comparison_years_are_configurable_not_hardcoded() {
        let toml = "default_baseline = 2023\ndefault_comparison = 2024\n";
        let c: Config = toml::from_str(toml).unwrap();
        assert_eq!(c.default_baseline, 2023);
        assert_eq!(c.default_comparison, 2024);
    }

    #[test]
    fn identity_overrides_load_from_the_same_file() {
        let toml = r#"
[identity]
also_mine = ["otheraccount/repo"]

[[identity.accounts]]
platform = "npm"
account = "ducks"
"#;
        let c: Config = toml::from_str(toml).unwrap();
        assert!(c.identity.owns_repository("otheraccount", "repo"));
        assert!(
            c.identity
                .confirms_account(roi_core::SourcePlatform::Npm, "ducks")
        );
    }
}
