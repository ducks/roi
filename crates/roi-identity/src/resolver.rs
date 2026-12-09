//! Resolving accounts and packages to a developer.

use chrono::{DateTime, Utc};
use roi_core::identity::IdentityEvidence;
use roi_core::{Confidence, IdentityLink, SourcePlatform};
use roi_sources::crates_io::CratesIoUser;
use roi_sources::registry::PackageMetadata;

use crate::overrides::IdentityOverrides;

/// What relationship a developer has to a package.
///
/// These are different claims and the report keeps them apart. Owning a
/// package is not the same as having published a given version of it, and
/// a package merely declaring your repository is weaker still.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageAssociation {
    /// The registry records the developer as publisher of at least one
    /// version in scope.
    PublishedByDeveloper,
    /// The developer owns the package but the publication was automated.
    OwnedPublishedByCi,
    /// The developer owns the package; the registry does not say who
    /// published each version.
    Owned,
    /// The package declares a repository the developer owns, but ownership
    /// of the package itself is unconfirmed.
    AssociatedWithRepository,
    /// Someone else published it.
    ThirdParty,
    /// No supportable relationship.
    Unrelated,
}

impl PackageAssociation {
    /// Whether this relationship justifies counting the package toward the
    /// developer's delivery metrics.
    pub fn counts_as_delivery(&self) -> bool {
        matches!(
            self,
            PackageAssociation::PublishedByDeveloper
                | PackageAssociation::OwnedPublishedByCi
                | PackageAssociation::Owned
        )
    }

    pub fn label(&self) -> &'static str {
        match self {
            PackageAssociation::PublishedByDeveloper => "published by developer",
            PackageAssociation::OwnedPublishedByCi => "owned, published by CI",
            PackageAssociation::Owned => "owned",
            PackageAssociation::AssociatedWithRepository => "associated with repository",
            PackageAssociation::ThirdParty => "published by a third party",
            PackageAssociation::Unrelated => "unrelated",
        }
    }
}

/// Classify a package's relationship to a developer.
pub fn association_for(
    meta: &PackageMetadata,
    developer_logins: &[String],
    owned_repo_owners: &[String],
    overrides: &IdentityOverrides,
) -> PackageAssociation {
    if overrides.disclaims(&meta.name) {
        return PackageAssociation::Unrelated;
    }

    let is_dev = |login: &str| {
        developer_logins
            .iter()
            .any(|l| l.eq_ignore_ascii_case(login))
    };

    let publishers: Vec<&str> = meta
        .versions
        .iter()
        .filter_map(|v| v.published_by.as_deref())
        .collect();

    if publishers.iter().any(|p| is_dev(p)) {
        return PackageAssociation::PublishedByDeveloper;
    }

    let owned = meta.owners.iter().any(|o| is_dev(o));

    if owned {
        // Owned, and every recorded publication was automated.
        if !publishers.is_empty()
            && publishers
                .iter()
                .all(|p| roi_core::Actor::looks_like_bot(p))
        {
            return PackageAssociation::OwnedPublishedByCi;
        }
        // Owned, and somebody else published every version.
        if !publishers.is_empty() && publishers.iter().all(|p| !is_dev(p)) {
            return PackageAssociation::ThirdParty;
        }
        return PackageAssociation::Owned;
    }

    // A third party published it and the developer does not own it.
    if !publishers.is_empty() {
        return PackageAssociation::ThirdParty;
    }

    // Fall back to the repository the package declares.
    if let Some((owner, name)) = meta.declared_repo_slug() {
        let matches_owned = owned_repo_owners
            .iter()
            .any(|o| o.eq_ignore_ascii_case(&owner))
            || overrides.owns_repository(&owner, &name);
        if matches_owned {
            return PackageAssociation::AssociatedWithRepository;
        }
    }

    PackageAssociation::Unrelated
}

/// Builds identity links from collected evidence.
pub struct Resolver {
    developer_id: String,
    /// The developer's forge login, used as the anchor identity.
    primary_login: String,
    /// The forge numeric user id, which makes a registry's asserted link
    /// checkable rather than a name match.
    forge_user_id: Option<String>,
    overrides: IdentityOverrides,
}

impl Resolver {
    pub fn new(
        developer_id: impl Into<String>,
        primary_login: impl Into<String>,
        forge_user_id: Option<String>,
        overrides: IdentityOverrides,
    ) -> Self {
        Self {
            developer_id: developer_id.into(),
            primary_login: primary_login.into(),
            forge_user_id,
            overrides,
        }
    }

    pub fn overrides(&self) -> &IdentityOverrides {
        &self.overrides
    }

    /// Resolve a crates.io account.
    ///
    /// crates.io asserts a GitHub link and serves the GitHub numeric user
    /// id in the avatar URL. When that id matches the forge id ROI already
    /// resolved, the link is verified: two independent sources agree on a
    /// stable identifier, not merely on a name.
    pub fn resolve_crates_io(&self, user: &CratesIoUser, at: DateTime<Utc>) -> IdentityLink {
        let mut evidence = Vec::new();

        if self
            .overrides
            .confirms_account(SourcePlatform::CratesIo, &user.login)
        {
            evidence.push(IdentityEvidence::UserSupplied {
                note: self
                    .overrides
                    .note_for(SourcePlatform::CratesIo, &user.login)
                    .unwrap_or("confirmed by user configuration")
                    .to_string(),
            });
        }

        let ids_agree = match (&self.forge_user_id, &user.github_user_id) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };

        if user.github_username_matches {
            evidence.push(IdentityEvidence::PlatformAssertedLink {
                detail: if ids_agree {
                    format!(
                        "crates.io reports github_username_matches=true and its avatar \
                         resolves to GitHub user id {}, matching the collected forge id",
                        user.github_user_id.as_deref().unwrap_or("?")
                    )
                } else {
                    "crates.io reports github_username_matches=true but no GitHub user id \
                     could be cross-checked"
                        .to_string()
                },
                // Only supply the id when it was actually corroborated.
                // Passing an unverified id would promote a name match to
                // Verified, which is the exact error this guards against.
                forge_user_id: ids_agree.then(|| user.github_user_id.clone()).flatten(),
            });
        } else if user.login.eq_ignore_ascii_case(&self.primary_login) {
            // Same name, no assertion from the platform. Weak on purpose.
            evidence.push(IdentityEvidence::UsernameSimilarity {
                forge_login: self.primary_login.clone(),
                registry_login: user.login.clone(),
            });
        }

        IdentityLink::from_evidence(
            &self.developer_id,
            SourcePlatform::CratesIo,
            &user.login,
            evidence,
            at,
        )
    }

    /// Resolve a registry account that makes no verifiable assertion, which
    /// is the npm and PyPI case.
    ///
    /// Without a user-supplied confirmation this can reach at most
    /// `Ambiguous`, so it will not feed a headline number. That is the
    /// intended outcome: npm having a `ducks` account proves nothing about
    /// who owns it.
    pub fn resolve_unasserted_registry(
        &self,
        platform: SourcePlatform,
        account: &str,
        at: DateTime<Utc>,
    ) -> IdentityLink {
        let mut evidence = Vec::new();

        if self.overrides.confirms_account(platform, account) {
            evidence.push(IdentityEvidence::UserSupplied {
                note: self
                    .overrides
                    .note_for(platform, account)
                    .unwrap_or("confirmed by user configuration")
                    .to_string(),
            });
        } else if account.eq_ignore_ascii_case(&self.primary_login) {
            evidence.push(IdentityEvidence::UsernameSimilarity {
                forge_login: self.primary_login.clone(),
                registry_login: account.to_string(),
            });
        }

        IdentityLink::from_evidence(&self.developer_id, platform, account, evidence, at)
    }

    /// Evidence linking a package to this developer, used to attribute
    /// publication events.
    pub fn package_evidence(
        &self,
        meta: &PackageMetadata,
        owned_repo_owners: &[String],
    ) -> Vec<IdentityEvidence> {
        let mut evidence = Vec::new();

        for v in &meta.versions {
            if let Some(publisher) = &v.published_by
                && publisher.eq_ignore_ascii_case(&self.primary_login)
            {
                evidence.push(IdentityEvidence::VersionPublishedBy {
                    package: meta.name.clone(),
                    version: v.version.clone(),
                    publisher: publisher.clone(),
                });
                // One confirmed publication is enough; listing every
                // version would pad the evidence without adding signal.
                break;
            }
        }

        if meta
            .owners
            .iter()
            .any(|o| o.eq_ignore_ascii_case(&self.primary_login))
        {
            evidence.push(IdentityEvidence::RegistryOwnership {
                package: meta.name.clone(),
                owner: self.primary_login.clone(),
            });
        }

        if let Some((owner, name)) = meta.declared_repo_slug() {
            let owned = owned_repo_owners
                .iter()
                .any(|o| o.eq_ignore_ascii_case(&owner))
                || self.overrides.owns_repository(&owner, &name);
            if owned {
                evidence.push(IdentityEvidence::RepositoryUrlMatch {
                    package: meta.name.clone(),
                    repository_url: meta
                        .declared_repository
                        .clone()
                        .unwrap_or_else(|| format!("{owner}/{name}")),
                });
            }
        }

        evidence
    }

    /// Confidence that a package belongs to this developer.
    pub fn package_confidence(
        &self,
        meta: &PackageMetadata,
        owned_repo_owners: &[String],
        at: DateTime<Utc>,
    ) -> Confidence {
        if self.overrides.disclaims(&meta.name) {
            return Confidence::Unresolved;
        }
        let evidence = self.package_evidence(meta, owned_repo_owners);
        IdentityLink::from_evidence(&self.developer_id, meta.platform, &meta.name, evidence, at)
            .confidence
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use roi_sources::registry::PackageVersion;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 9, 0, 0, 0).unwrap()
    }

    fn resolver(overrides: IdentityOverrides) -> Resolver {
        Resolver::new("github:ducks", "ducks", Some("868959".into()), overrides)
    }

    fn pkg(
        name: &str,
        owners: Vec<&str>,
        publisher: Option<&str>,
        repo: Option<&str>,
    ) -> PackageMetadata {
        PackageMetadata {
            platform: SourcePlatform::CratesIo,
            name: name.into(),
            declared_repository: repo.map(|s| s.to_string()),
            owners: owners.into_iter().map(|s| s.to_string()).collect(),
            versions: vec![PackageVersion {
                package: name.into(),
                version: "1.0.0".into(),
                published_at: now(),
                yanked: false,
                published_by: publisher.map(|s| s.to_string()),
                downloads: None,
                prerelease_override: None,
            }],
        }
    }

    #[test]
    fn crates_io_link_is_verified_when_the_github_id_corroborates() {
        let user = CratesIoUser {
            id: 4812,
            login: "ducks".into(),
            github_username_matches: true,
            github_user_id: Some("868959".into()),
        };
        let link = resolver(Default::default()).resolve_crates_io(&user, now());
        assert_eq!(link.confidence, Confidence::Verified);
        assert!(link.confidence.counts_by_default());
    }

    #[test]
    fn an_asserted_link_whose_id_disagrees_is_not_verified() {
        // Someone else's crates.io account that happens to assert a GitHub
        // link. The ids must agree before this is treated as the same
        // person.
        let user = CratesIoUser {
            id: 999,
            login: "ducks".into(),
            github_username_matches: true,
            github_user_id: Some("12345".into()),
        };
        let link = resolver(Default::default()).resolve_crates_io(&user, now());
        assert_eq!(link.confidence, Confidence::Inferred);
        assert!(!link.confidence.counts_by_default());
    }

    #[test]
    fn a_name_match_without_a_platform_assertion_stays_ambiguous() {
        let user = CratesIoUser {
            id: 1,
            login: "ducks".into(),
            github_username_matches: false,
            github_user_id: None,
        };
        let link = resolver(Default::default()).resolve_crates_io(&user, now());
        assert_eq!(link.confidence, Confidence::Ambiguous);
    }

    #[test]
    fn npm_and_pypi_accounts_are_ambiguous_without_confirmation() {
        let r = resolver(Default::default());
        for platform in [SourcePlatform::Npm, SourcePlatform::PyPI] {
            let link = r.resolve_unasserted_registry(platform, "ducks", now());
            assert_eq!(
                link.confidence,
                Confidence::Ambiguous,
                "{platform:?} offers no verifiable assertion"
            );
            assert!(!link.confidence.counts_by_default());
        }
    }

    #[test]
    fn a_user_confirmation_makes_an_unasserted_account_verified() {
        let overrides =
            IdentityOverrides::from_toml("[[accounts]]\nplatform = \"npm\"\naccount = \"ducks\"\n")
                .unwrap();
        let link =
            resolver(overrides).resolve_unasserted_registry(SourcePlatform::Npm, "ducks", now());
        assert_eq!(link.confidence, Confidence::Verified);
    }

    #[test]
    fn a_version_published_by_the_developer_is_the_strongest_package_signal() {
        let r = resolver(Default::default());
        let meta = pkg("jobl", vec![], Some("ducks"), None);
        let conf = r.package_confidence(&meta, &[], now());
        assert_eq!(conf, Confidence::StronglySupported);
        assert!(conf.counts_by_default());
    }

    #[test]
    fn a_package_with_no_repository_is_still_resolved_by_ownership() {
        // Four crates in the reference account declare no repository.
        let r = resolver(Default::default());
        let meta = pkg("claux", vec!["ducks"], None, None);
        assert_eq!(
            r.package_confidence(&meta, &[], now()),
            Confidence::StronglySupported
        );
    }

    #[test]
    fn a_repository_url_alone_is_only_inferred() {
        let r = resolver(Default::default());
        let meta = pkg(
            "thing",
            vec![],
            None,
            Some("https://github.com/ducks/thing"),
        );
        assert_eq!(
            r.package_confidence(&meta, &["ducks".into()], now()),
            Confidence::Inferred
        );
    }

    #[test]
    fn the_cross_account_crate_resolves_only_with_an_override() {
        // whoami-cli declares jakegoldsborough/whoami-spec while being
        // owned by ducks on crates.io.
        let meta = pkg(
            "whoami-cli",
            vec!["ducks"],
            Some("ducks"),
            Some("https://github.com/jakegoldsborough/whoami-spec"),
        );

        // Without an override the repository link does not corroborate,
        // though registry ownership still carries it.
        let plain = resolver(Default::default());
        let ev = plain.package_evidence(&meta, &["ducks".into()]);
        assert!(
            !ev.iter()
                .any(|e| matches!(e, IdentityEvidence::RepositoryUrlMatch { .. })),
            "a repository under another account must not match by default"
        );

        // With the override, the repository link is recognised too.
        let with_override = resolver(
            IdentityOverrides::from_toml("also_mine = [\"jakegoldsborough/whoami-spec\"]").unwrap(),
        );
        let ev = with_override.package_evidence(&meta, &["ducks".into()]);
        assert!(
            ev.iter()
                .any(|e| matches!(e, IdentityEvidence::RepositoryUrlMatch { .. }))
        );
    }

    #[test]
    fn a_disclaimed_package_is_unresolved_regardless_of_evidence() {
        let r = resolver(IdentityOverrides::from_toml("not_mine = [\"jobl\"]").unwrap());
        let meta = pkg("jobl", vec!["ducks"], Some("ducks"), None);
        assert_eq!(
            r.package_confidence(&meta, &[], now()),
            Confidence::Unresolved
        );
    }

    #[test]
    fn association_distinguishes_publishing_from_owning() {
        let o = IdentityOverrides::default();
        let logins = vec!["ducks".to_string()];

        assert_eq!(
            association_for(
                &pkg("a", vec!["ducks"], Some("ducks"), None),
                &logins,
                &[],
                &o
            ),
            PackageAssociation::PublishedByDeveloper
        );
        assert_eq!(
            association_for(
                &pkg("b", vec!["ducks"], Some("github-actions[bot]"), None),
                &logins,
                &[],
                &o
            ),
            PackageAssociation::OwnedPublishedByCi
        );
        assert_eq!(
            association_for(&pkg("c", vec!["ducks"], None, None), &logins, &[], &o),
            PackageAssociation::Owned
        );
    }

    #[test]
    fn association_detects_a_third_party_publication() {
        let o = IdentityOverrides::default();
        let logins = vec!["ducks".to_string()];
        let meta = pkg("shared", vec!["someone"], Some("someone"), None);
        let assoc = association_for(&meta, &logins, &[], &o);
        assert_eq!(assoc, PackageAssociation::ThirdParty);
        assert!(!assoc.counts_as_delivery());
    }

    #[test]
    fn repository_association_alone_does_not_count_as_delivery() {
        let o = IdentityOverrides::default();
        let meta = pkg(
            "thing",
            vec![],
            None,
            Some("https://github.com/ducks/thing"),
        );
        let assoc = association_for(&meta, &["ducks".into()], &["ducks".into()], &o);
        assert_eq!(assoc, PackageAssociation::AssociatedWithRepository);
        assert!(
            !assoc.counts_as_delivery(),
            "a package merely declaring your repo is not evidence you shipped it"
        );
    }

    #[test]
    fn ci_published_packages_still_count_as_delivery() {
        // The pipeline is the developer's own work, even if the publication
        // event was automated.
        assert!(PackageAssociation::OwnedPublishedByCi.counts_as_delivery());
    }
}
