//! Repository and package metadata persistence.

use chrono::{DateTime, Utc};
use roi_core::{Period, SourcePlatform};
use rusqlite::params;

use crate::{Result, Store};

/// Repository metadata as collected from a forge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRecord {
    pub platform: SourcePlatform,
    pub name_with_owner: String,
    pub created_at: Option<DateTime<Utc>>,
    pub is_fork: bool,
    pub is_archived: bool,
    pub is_private: bool,
    pub primary_language: Option<String>,
    pub stargazer_count: Option<i64>,
    pub fork_count: Option<i64>,
    pub owner_login: Option<String>,
}

impl Store {
    pub fn put_repository(&self, repo: &RepoRecord) -> Result<i64> {
        self.conn().execute(
            "INSERT INTO repositories (
                 platform, name_with_owner, created_at, is_fork, is_archived,
                 is_private, primary_language, stargazer_count, fork_count,
                 owner_login, collected_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT(platform, name_with_owner) DO UPDATE SET
                 created_at = excluded.created_at,
                 is_fork = excluded.is_fork,
                 is_archived = excluded.is_archived,
                 is_private = excluded.is_private,
                 primary_language = excluded.primary_language,
                 stargazer_count = excluded.stargazer_count,
                 fork_count = excluded.fork_count,
                 owner_login = excluded.owner_login,
                 collected_at = excluded.collected_at",
            params![
                repo.platform.slug(),
                repo.name_with_owner,
                repo.created_at.map(|d| d.to_rfc3339()),
                repo.is_fork as i64,
                repo.is_archived as i64,
                repo.is_private as i64,
                repo.primary_language,
                repo.stargazer_count,
                repo.fork_count,
                repo.owner_login,
                Utc::now().to_rfc3339(),
            ],
        )?;
        let id: i64 = self.conn().query_row(
            "SELECT id FROM repositories WHERE platform = ?1 AND name_with_owner = ?2",
            params![repo.platform.slug(), repo.name_with_owner],
            |r| r.get(0),
        )?;
        Ok(id)
    }

    /// Repositories created within a period, excluding forks.
    ///
    /// Forks are excluded because forking is not creating a project.
    pub fn repositories_created_in(&self, period: Period) -> Result<Vec<String>> {
        let mut stmt = self.conn().prepare(
            "SELECT name_with_owner FROM repositories
             WHERE is_fork = 0 AND created_at >= ?1 AND created_at < ?2
             ORDER BY created_at",
        )?;
        let rows = stmt.query_map(
            params![period.start.to_rfc3339(), period.end.to_rfc3339()],
            |r| r.get::<_, String>(0),
        )?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Repositories that existed before a period began, which is the
    /// population for maintenance metrics.
    pub fn repositories_existing_before(&self, period: Period) -> Result<Vec<String>> {
        let mut stmt = self.conn().prepare(
            "SELECT name_with_owner FROM repositories
             WHERE is_fork = 0 AND created_at IS NOT NULL AND created_at < ?1
             ORDER BY created_at",
        )?;
        let rows = stmt.query_map(params![period.start.to_rfc3339()], |r| {
            r.get::<_, String>(0)
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn put_repository_language(
        &self,
        repository_id: i64,
        language: &str,
        bytes: i64,
    ) -> Result<()> {
        self.conn().execute(
            "INSERT INTO repository_languages (repository_id, language, bytes, collected_at)
             VALUES (?1,?2,?3,?4)
             ON CONFLICT(repository_id, language) DO UPDATE SET
                 bytes = excluded.bytes, collected_at = excluded.collected_at",
            params![repository_id, language, bytes, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    /// Record a package and the repository it declares, if any.
    pub fn put_package(
        &self,
        platform: SourcePlatform,
        name: &str,
        declared_repository: Option<&str>,
        first_published_at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        self.conn().execute(
            "INSERT INTO packages
                 (platform, name, declared_repository, first_published_at, collected_at)
             VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(platform, name) DO UPDATE SET
                 declared_repository = excluded.declared_repository,
                 first_published_at = excluded.first_published_at,
                 collected_at = excluded.collected_at",
            params![
                platform.slug(),
                name,
                declared_repository,
                first_published_at.map(|d| d.to_rfc3339()),
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Packages whose first-ever publication falls inside a period.
    pub fn packages_first_published_in(&self, period: Period) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn().prepare(
            "SELECT platform, name FROM packages
             WHERE first_published_at >= ?1 AND first_published_at < ?2
             ORDER BY first_published_at",
        )?;
        let rows = stmt.query_map(
            params![period.start.to_rfc3339(), period.end.to_rfc3339()],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn repo(name: &str, created: Option<DateTime<Utc>>, fork: bool) -> RepoRecord {
        RepoRecord {
            platform: SourcePlatform::GitHub,
            name_with_owner: name.to_string(),
            created_at: created,
            is_fork: fork,
            is_archived: false,
            is_private: false,
            primary_language: Some("Rust".into()),
            stargazer_count: Some(3),
            fork_count: Some(0),
            owner_login: Some("ducks".into()),
        }
    }

    fn at(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap()
    }

    #[test]
    fn repositories_upsert_rather_than_duplicate() {
        let store = Store::open_in_memory().unwrap();
        let a = store
            .put_repository(&repo("ducks/roi", Some(at(2026, 12, 9)), false))
            .unwrap();
        let b = store
            .put_repository(&repo("ducks/roi", Some(at(2026, 12, 9)), false))
            .unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn creation_query_respects_period_and_excludes_forks() {
        let store = Store::open_in_memory().unwrap();
        store
            .put_repository(&repo("ducks/new", Some(at(2026, 3, 1)), false))
            .unwrap();
        store
            .put_repository(&repo("ducks/old", Some(at(2025, 3, 1)), false))
            .unwrap();
        store
            .put_repository(&repo("ducks/forked", Some(at(2026, 4, 1)), true))
            .unwrap();

        let created = store
            .repositories_created_in(Period::calendar_year(2026))
            .unwrap();
        assert_eq!(created, vec!["ducks/new".to_string()]);
    }

    #[test]
    fn maintenance_population_is_repos_predating_the_period() {
        let store = Store::open_in_memory().unwrap();
        store
            .put_repository(&repo("ducks/old", Some(at(2024, 1, 1)), false))
            .unwrap();
        store
            .put_repository(&repo("ducks/new", Some(at(2026, 1, 1)), false))
            .unwrap();

        let existing = store
            .repositories_existing_before(Period::calendar_year(2026))
            .unwrap();
        assert_eq!(existing, vec!["ducks/old".to_string()]);
    }

    #[test]
    fn packages_first_published_is_period_scoped() {
        let store = Store::open_in_memory().unwrap();
        // Mirrors the reference account: jobl first published 2025-12-14,
        // pg-bus first published 2026-10-05.
        store
            .put_package(
                SourcePlatform::CratesIo,
                "jobl",
                Some("https://github.com/ducks/jobl"),
                Some(at(2025, 12, 14)),
            )
            .unwrap();
        store
            .put_package(
                SourcePlatform::CratesIo,
                "pg-bus",
                Some("https://github.com/ducks/pg-bus"),
                Some(at(2026, 10, 5)),
            )
            .unwrap();

        let in_2026 = store
            .packages_first_published_in(Period::calendar_year(2026))
            .unwrap();
        assert_eq!(in_2026.len(), 1);
        assert_eq!(in_2026[0].1, "pg-bus");
    }

    #[test]
    fn a_package_with_no_declared_repository_is_still_stored() {
        // Four crates in the reference account declare no repository.
        let store = Store::open_in_memory().unwrap();
        store
            .put_package(
                SourcePlatform::CratesIo,
                "claux",
                None,
                Some(at(2026, 4, 2)),
            )
            .unwrap();
        let n: i64 = store
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM packages WHERE declared_repository IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }
}
