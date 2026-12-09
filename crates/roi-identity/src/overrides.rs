//! User-supplied identity mappings.
//!
//! Loaded from configuration rather than compiled in, so no account is
//! hardcoded into the application. An override always wins over inference.

use std::collections::BTreeMap;

use roi_core::SourcePlatform;
use serde::{Deserialize, Serialize};

/// One explicit mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverrideEntry {
    /// Platform the account belongs to, as a slug such as `crates.io`.
    pub platform: String,
    /// Account name on that platform.
    pub account: String,
    /// Why the user asserts this, recorded so a report can show it.
    #[serde(default)]
    pub note: Option<String>,
}

/// Explicit mappings and exclusions supplied by the user.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityOverrides {
    /// Accounts the user confirms are theirs.
    #[serde(default)]
    pub accounts: Vec<OverrideEntry>,
    /// Repositories owned by other forge accounts that are nonetheless the
    /// same person. Keyed by `owner/name`.
    #[serde(default)]
    pub also_mine: Vec<String>,
    /// Packages the user explicitly disclaims, even if metadata links them.
    #[serde(default)]
    pub not_mine: Vec<String>,
}

impl IdentityOverrides {
    pub fn from_toml(s: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(s)
    }

    /// Whether the user confirmed this account.
    pub fn confirms_account(&self, platform: SourcePlatform, account: &str) -> bool {
        self.accounts.iter().any(|e| {
            e.platform.eq_ignore_ascii_case(platform.slug())
                && e.account.eq_ignore_ascii_case(account)
        })
    }

    /// Whether a repository owner other than the primary login is still the
    /// same person.
    pub fn owns_repository(&self, owner: &str, name: &str) -> bool {
        let slug = format!("{owner}/{name}");
        self.also_mine.iter().any(|m| m.eq_ignore_ascii_case(&slug))
            // A bare owner entry claims every repository under it.
            || self.also_mine.iter().any(|m| m.eq_ignore_ascii_case(owner))
    }

    /// Whether the user disclaimed this package.
    pub fn disclaims(&self, package: &str) -> bool {
        self.not_mine
            .iter()
            .any(|p| p.eq_ignore_ascii_case(package))
    }

    /// The note the user attached to an account, for display.
    pub fn note_for(&self, platform: SourcePlatform, account: &str) -> Option<&str> {
        self.accounts
            .iter()
            .find(|e| {
                e.platform.eq_ignore_ascii_case(platform.slug())
                    && e.account.eq_ignore_ascii_case(account)
            })
            .and_then(|e| e.note.as_deref())
    }

    /// Group confirmed accounts by platform, for display and lookup.
    pub fn by_platform(&self) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for e in &self.accounts {
            out.entry(e.platform.clone())
                .or_default()
                .push(e.account.clone());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Root-level keys must precede the [[accounts]] tables. In TOML, a
    // bare key written after a table header belongs to that table, so
    // placing also_mine at the bottom would silently attach it to the last
    // account instead of the document root.
    const SAMPLE: &str = r#"
also_mine = ["jakegoldsborough/whoami-spec"]
not_mine = ["some-crate-i-only-contributed-to"]

[[accounts]]
platform = "crates.io"
account = "ducks"
note = "same person, verified by github_username_matches"

[[accounts]]
platform = "npm"
account = "ducks"
"#;

    #[test]
    fn parses_a_configuration_file() {
        let o = IdentityOverrides::from_toml(SAMPLE).unwrap();
        assert_eq!(o.accounts.len(), 2);
        assert!(o.confirms_account(SourcePlatform::CratesIo, "ducks"));
        assert!(o.confirms_account(SourcePlatform::Npm, "ducks"));
        assert!(!o.confirms_account(SourcePlatform::PyPI, "ducks"));
    }

    #[test]
    fn account_matching_is_case_insensitive() {
        let o = IdentityOverrides::from_toml(SAMPLE).unwrap();
        assert!(o.confirms_account(SourcePlatform::CratesIo, "DUCKS"));
    }

    #[test]
    fn resolves_the_cross_account_repository_case() {
        // The real case: a crate declares a repository under a second
        // GitHub account belonging to the same person.
        let o = IdentityOverrides::from_toml(SAMPLE).unwrap();
        assert!(o.owns_repository("jakegoldsborough", "whoami-spec"));
        assert!(!o.owns_repository("someoneelse", "their-thing"));
    }

    #[test]
    fn a_bare_owner_entry_claims_all_its_repositories() {
        let o = IdentityOverrides::from_toml("also_mine = [\"jakegoldsborough\"]").unwrap();
        assert!(o.owns_repository("jakegoldsborough", "anything"));
    }

    #[test]
    fn disclaimed_packages_are_honoured() {
        let o = IdentityOverrides::from_toml(SAMPLE).unwrap();
        assert!(o.disclaims("some-crate-i-only-contributed-to"));
        assert!(!o.disclaims("jobl"));
    }

    #[test]
    fn an_empty_configuration_is_valid() {
        let o = IdentityOverrides::from_toml("").unwrap();
        assert!(o.accounts.is_empty());
        assert!(!o.confirms_account(SourcePlatform::CratesIo, "anyone"));
    }

    #[test]
    fn root_keys_placed_after_a_table_do_not_reach_the_root() {
        // Documents the TOML scoping trap the example config must avoid:
        // also_mine here is absorbed into the accounts entry, so the
        // override silently does nothing.
        let bad = r#"
[[accounts]]
platform = "crates.io"
account = "ducks"

also_mine = ["jakegoldsborough/whoami-spec"]
"#;
        let o = IdentityOverrides::from_toml(bad).unwrap();
        assert!(
            !o.owns_repository("jakegoldsborough", "whoami-spec"),
            "misplaced key must not appear to work"
        );
        assert!(o.also_mine.is_empty());
    }

    #[test]
    fn notes_are_retrievable_for_display() {
        let o = IdentityOverrides::from_toml(SAMPLE).unwrap();
        assert!(
            o.note_for(SourcePlatform::CratesIo, "ducks")
                .unwrap()
                .contains("verified")
        );
        assert!(o.note_for(SourcePlatform::Npm, "ducks").is_none());
    }
}
