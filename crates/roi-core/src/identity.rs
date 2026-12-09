//! Evidence-based identity association.
//!
//! A GitHub login is not a crates.io login, an npm account or a PyPI
//! maintainer. This module exists so that a guess can never be stored as
//! though it were a fact.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::event::SourcePlatform;

/// How much the evidence supports an association.
///
/// Ordering matters: `Verified` is the strongest. Only `Verified` and
/// `StronglySupported` count toward headline metrics by default; weaker
/// links are collected and shown, but kept out of totals unless the user
/// confirms them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    /// No association found.
    Unresolved = 0,
    /// Several candidates and no way to choose between them.
    Ambiguous = 1,
    /// Circumstantial evidence only, such as a matching username.
    Inferred = 2,
    /// Multiple independent signals agree, such as a registry package
    /// declaring a repository the developer demonstrably owns.
    StronglySupported = 3,
    /// The platform itself asserts the link. crates.io returning
    /// `github_username_matches: true` with the GitHub numeric user id is
    /// the example this project was built against.
    Verified = 4,
}

impl Confidence {
    /// Whether an association at this level may contribute to a headline
    /// number without user confirmation.
    pub fn counts_by_default(&self) -> bool {
        *self >= Confidence::StronglySupported
    }

    pub fn label(&self) -> &'static str {
        match self {
            Confidence::Verified => "verified",
            Confidence::StronglySupported => "strongly supported",
            Confidence::Inferred => "inferred",
            Confidence::Ambiguous => "ambiguous",
            Confidence::Unresolved => "unresolved",
        }
    }
}

/// A single piece of evidence supporting an identity association.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IdentityEvidence {
    /// The registry account explicitly asserts the forge account, and the
    /// asserted numeric id matches. Strongest available signal.
    PlatformAssertedLink {
        detail: String,
        forge_user_id: Option<String>,
    },
    /// A package declares a source repository owned by this developer.
    RepositoryUrlMatch {
        package: String,
        repository_url: String,
    },
    /// A repository manifest names this distribution.
    ManifestDeclaresPackage {
        repository: String,
        manifest_path: String,
        package: String,
    },
    /// The registry records this account as publisher of a version.
    VersionPublishedBy {
        package: String,
        version: String,
        publisher: String,
    },
    /// Registry ownership listing.
    RegistryOwnership { package: String, owner: String },
    /// Only the strings look alike. On its own this is never enough.
    UsernameSimilarity {
        forge_login: String,
        registry_login: String,
    },
    /// The user told us.
    UserSupplied { note: String },
}

impl IdentityEvidence {
    /// Confidence this single piece of evidence can justify on its own.
    pub fn standalone_confidence(&self) -> Confidence {
        match self {
            IdentityEvidence::PlatformAssertedLink { forge_user_id, .. } => {
                // An asserted link carrying a numeric id is checkable.
                // Without the id it is just a claim about a name.
                if forge_user_id.is_some() {
                    Confidence::Verified
                } else {
                    Confidence::Inferred
                }
            }
            IdentityEvidence::UserSupplied { .. } => Confidence::Verified,
            IdentityEvidence::VersionPublishedBy { .. }
            | IdentityEvidence::RegistryOwnership { .. } => Confidence::StronglySupported,
            // A repository URL shows the package relates to the repository.
            // It does not by itself show who published it.
            IdentityEvidence::RepositoryUrlMatch { .. }
            | IdentityEvidence::ManifestDeclaresPackage { .. } => Confidence::Inferred,
            IdentityEvidence::UsernameSimilarity { .. } => Confidence::Ambiguous,
        }
    }
}

/// An association between a developer and an account on another platform,
/// carrying the evidence that produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityLink {
    pub developer_id: String,
    pub platform: SourcePlatform,
    pub account: String,
    pub confidence: Confidence,
    pub evidence: Vec<IdentityEvidence>,
    pub resolved_at: DateTime<Utc>,
    /// Set when a user has overridden the inferred result. An override is
    /// always honoured over inference.
    pub user_override: bool,
}

impl IdentityLink {
    /// Build a link whose confidence is derived from its evidence.
    ///
    /// Two independent `Inferred` signals are promoted to
    /// `StronglySupported`: a package that both declares the developer's
    /// repository and is declared by that repository's manifest is
    /// corroborated from both directions. A single signal is never promoted.
    pub fn from_evidence(
        developer_id: impl Into<String>,
        platform: SourcePlatform,
        account: impl Into<String>,
        evidence: Vec<IdentityEvidence>,
        resolved_at: DateTime<Utc>,
    ) -> Self {
        let best = evidence
            .iter()
            .map(|e| e.standalone_confidence())
            .max()
            .unwrap_or(Confidence::Unresolved);

        let corroborating = evidence
            .iter()
            .filter(|e| e.standalone_confidence() >= Confidence::Inferred)
            .count();

        let confidence = if best == Confidence::Inferred && corroborating >= 2 {
            Confidence::StronglySupported
        } else {
            best
        };

        Self {
            developer_id: developer_id.into(),
            platform,
            account: account.into(),
            confidence,
            evidence,
            resolved_at,
            user_override: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 9, 0, 0, 0).unwrap()
    }

    #[test]
    fn username_similarity_alone_never_counts() {
        let link = IdentityLink::from_evidence(
            "dev",
            SourcePlatform::Npm,
            "ducks",
            vec![IdentityEvidence::UsernameSimilarity {
                forge_login: "ducks".into(),
                registry_login: "ducks".into(),
            }],
            now(),
        );
        assert_eq!(link.confidence, Confidence::Ambiguous);
        assert!(!link.confidence.counts_by_default());
    }

    #[test]
    fn crates_io_asserted_link_with_numeric_id_is_verified() {
        let link = IdentityLink::from_evidence(
            "dev",
            SourcePlatform::CratesIo,
            "ducks",
            vec![IdentityEvidence::PlatformAssertedLink {
                detail: "github_username_matches=true".into(),
                forge_user_id: Some("868959".into()),
            }],
            now(),
        );
        assert_eq!(link.confidence, Confidence::Verified);
        assert!(link.confidence.counts_by_default());
    }

    #[test]
    fn asserted_link_without_an_id_is_only_inferred() {
        let link = IdentityLink::from_evidence(
            "dev",
            SourcePlatform::CratesIo,
            "ducks",
            vec![IdentityEvidence::PlatformAssertedLink {
                detail: "name matches".into(),
                forge_user_id: None,
            }],
            now(),
        );
        assert_eq!(link.confidence, Confidence::Inferred);
    }

    #[test]
    fn two_independent_inferred_signals_corroborate() {
        let link = IdentityLink::from_evidence(
            "dev",
            SourcePlatform::PyPI,
            "ducks",
            vec![
                IdentityEvidence::RepositoryUrlMatch {
                    package: "thing".into(),
                    repository_url: "https://github.com/ducks/thing".into(),
                },
                IdentityEvidence::ManifestDeclaresPackage {
                    repository: "ducks/thing".into(),
                    manifest_path: "pyproject.toml".into(),
                    package: "thing".into(),
                },
            ],
            now(),
        );
        assert_eq!(link.confidence, Confidence::StronglySupported);
    }

    #[test]
    fn one_inferred_signal_is_not_promoted() {
        let link = IdentityLink::from_evidence(
            "dev",
            SourcePlatform::PyPI,
            "ducks",
            vec![IdentityEvidence::RepositoryUrlMatch {
                package: "thing".into(),
                repository_url: "https://github.com/ducks/thing".into(),
            }],
            now(),
        );
        assert_eq!(link.confidence, Confidence::Inferred);
        assert!(!link.confidence.counts_by_default());
    }

    #[test]
    fn no_evidence_means_unresolved() {
        let link = IdentityLink::from_evidence("dev", SourcePlatform::Npm, "x", vec![], now());
        assert_eq!(link.confidence, Confidence::Unresolved);
    }
}
