//! Repository and package metadata persistence.

use chrono::{DateTime, Utc};
use roi_core::{Period, SourcePlatform};
use rusqlite::params;

use crate::{Result, StorageError, Store};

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
    /// Store repository metadata.
    ///
    /// Private repositories are rejected rather than stored. The adapter
    /// already filters them, so reaching here means a caller forgot, and
    /// a name that is never written cannot leak into a report. Returning
    /// an error rather than silently skipping makes the mistake loud.
    pub fn put_repository(&self, developer_id: &str, repo: &RepoRecord) -> Result<i64> {
        if repo.is_private {
            return Err(StorageError::PrivateDataRejected(
                repo.name_with_owner.clone(),
            ));
        }

        self.conn().execute(
            "INSERT INTO repositories (
                 platform, name_with_owner, created_at, is_fork, is_archived,
                 is_private, primary_language, stargazer_count, fork_count,
                 owner_login, collected_at, developer_id
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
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
                developer_id,
            ],
        )?;
        let id: i64 = self.conn().query_row(
            "SELECT id FROM repositories
             WHERE platform = ?1 AND name_with_owner = ?2 AND developer_id = ?3",
            params![repo.platform.slug(), repo.name_with_owner, developer_id],
            |r| r.get(0),
        )?;
        Ok(id)
    }

    /// Repositories created within a period, excluding forks.
    ///
    /// Forks are excluded because forking is not creating a project.
    pub fn repositories_created_in(
        &self,
        developer_id: &str,
        period: Period,
    ) -> Result<Vec<String>> {
        let mut stmt = self.conn().prepare(
            "SELECT name_with_owner FROM repositories
             WHERE developer_id = ?3
               AND is_fork = 0 AND created_at >= ?1 AND created_at < ?2
             ORDER BY created_at",
        )?;
        let rows = stmt.query_map(
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get::<_, String>(0),
        )?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Repositories that existed before a period began, which is the
    /// population for maintenance metrics.
    pub fn repositories_existing_before(
        &self,
        developer_id: &str,
        period: Period,
    ) -> Result<Vec<String>> {
        let mut stmt = self.conn().prepare(
            "SELECT name_with_owner FROM repositories
             WHERE developer_id = ?2
               AND is_fork = 0 AND created_at IS NOT NULL AND created_at < ?1
             ORDER BY created_at",
        )?;
        let rows = stmt.query_map(params![period.start.to_rfc3339(), developer_id], |r| {
            r.get::<_, String>(0)
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Record a repository's language byte count.
    ///
    /// Not scoped directly: `repository_id` comes from
    /// [`Self::put_repository`], which is scoped, so a row here can only
    /// reference a repository already attributed to one developer.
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
    ///
    /// `repo_slug` is the declared repository normalized to `owner/name`,
    /// computed once here so queries can join on it directly rather than
    /// parsing URLs inline. A package declaring no repository, or one
    /// that does not parse, stores null and simply does not join.
    pub fn put_package(
        &self,
        developer_id: &str,
        platform: SourcePlatform,
        name: &str,
        declared_repository: Option<&str>,
        first_published_at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        let repo_slug = declared_repository
            .and_then(normalize_repo_slug)
            .map(|(owner, name)| format!("{owner}/{name}"));

        self.conn().execute(
            "INSERT INTO packages
                 (platform, name, declared_repository, repo_slug,
                  first_published_at, collected_at, developer_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(platform, name) DO UPDATE SET
                 declared_repository = excluded.declared_repository,
                 repo_slug = excluded.repo_slug,
                 first_published_at = excluded.first_published_at,
                 collected_at = excluded.collected_at",
            params![
                platform.slug(),
                name,
                declared_repository,
                repo_slug,
                first_published_at.map(|d| d.to_rfc3339()),
                Utc::now().to_rfc3339(),
                developer_id,
            ],
        )?;
        Ok(())
    }

    /// Pre-existing repositories that received meaningful work in a period.
    ///
    /// "Meaningful" is the configured commit threshold, applied to
    /// non-bot commits attributed to the developer. The threshold exists
    /// so a single automated dependency bump cannot qualify a project as
    /// actively maintained.
    ///
    /// The population is repositories created before the period began. A
    /// project created and worked on within the period is new work, not
    /// maintenance.
    pub fn repositories_maintained_in(
        &self,
        developer_id: &str,
        period: Period,
        min_commits: u32,
    ) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn().prepare(
            "SELECT e.source_id, SUM(e.weight) AS commits
             FROM events e
             JOIN repositories r ON r.name_with_owner = e.source_id
                 AND r.developer_id = e.developer_id
             WHERE e.kind = 'repository_commits_attributed'
               AND e.developer_id = ?4
               AND e.actor_is_bot = 0
               AND e.occurred_at >= ?1 AND e.occurred_at < ?2
               AND r.is_fork = 0
               AND r.created_at IS NOT NULL
               AND r.created_at < ?1
             GROUP BY e.source_id
             HAVING commits >= ?3
             ORDER BY commits DESC",
        )?;
        let rows = stmt.query_map(
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                min_commits as i64,
                developer_id
            ],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Distinct repositories the developer committed to in a period,
    /// split into their own and other people's.
    pub fn repositories_touched_in(
        &self,
        developer_id: &str,
        period: Period,
        owner_login: &str,
    ) -> Result<(usize, usize)> {
        // Only repositories that actually received a commit. A
        // repository is queried for attribution because the developer
        // was active there at some point, so a zero-weight row means
        // "looked, found nothing in this period" rather than "contributed".
        let mut stmt = self.conn().prepare(
            "SELECT DISTINCT source_id FROM events
             WHERE developer_id = ?3
               AND kind = 'repository_commits_attributed'
               AND weight > 0
               AND occurred_at >= ?1 AND occurred_at < ?2",
        )?;
        let rows = stmt.query_map(
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get::<_, String>(0),
        )?;

        let prefix = format!("{}/", owner_login.to_ascii_lowercase());
        let mut own = 0;
        let mut external = 0;
        for row in rows {
            let name = row?;
            if name.to_ascii_lowercase().starts_with(&prefix) {
                own += 1;
            } else {
                external += 1;
            }
        }
        Ok((own, external))
    }

    /// Registries that received a first-ever publication during a
    /// period.
    ///
    /// The strongest breadth signal available. Publishing to a registry
    /// is a dated, deliberate, externally verifiable act, unlike a
    /// language byte count which only describes a repository today.
    ///
    /// "First-ever" means the developer had never published to that
    /// registry before the period began, so re-publishing to a familiar
    /// registry does not count as entering it.
    pub fn ecosystems_entered_in(&self, developer_id: &str, period: Period) -> Result<Vec<String>> {
        let mut stmt = self.conn().prepare(
            "SELECT platform, MIN(first_published_at) AS entered
             FROM packages
             WHERE first_published_at IS NOT NULL AND developer_id = ?3
             GROUP BY platform
             HAVING entered >= ?1 AND entered < ?2
             ORDER BY platform",
        )?;
        let rows = stmt.query_map(
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get::<_, String>(0),
        )?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Languages the developer used meaningfully in repositories they
    /// worked on during a period.
    ///
    /// The threshold is applied **per repository**, not to a global byte
    /// total. A global share lets one large project dominate: in the
    /// reference account Rust is 64% of all bytes while Nix, used
    /// deliberately in 78 separate repositories, is under 1% and would
    /// be discarded. Breadth is about how widely a language is used, not
    /// how many bytes it accounts for.
    ///
    /// Within a repository the threshold still does its job, keeping a
    /// generated config file or a stray snippet from registering as
    /// adopting a language.
    ///
    /// Returns each language with the number of repositories it clears
    /// the threshold in, most widespread first.
    ///
    /// Still weak evidence, and labelled as such wherever it appears.
    /// GitHub reports bytes as they are today, so a repository rewritten
    /// from one language to another reports both regardless of when
    /// either was written.
    pub fn languages_used_in(
        &self,
        developer_id: &str,
        period: Period,
        min_share: f64,
    ) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn().prepare(
            "WITH active AS (
                 SELECT r.id FROM repositories r
                 WHERE r.is_fork = 0
                   AND r.developer_id = ?4
                   AND EXISTS (
                       SELECT 1 FROM events e
                       WHERE e.kind = 'repository_commits_attributed'
                         AND e.developer_id = ?4
                         AND e.source_id = r.name_with_owner
                         AND e.weight > 0
                         AND e.occurred_at >= ?1 AND e.occurred_at < ?2
                   )
             ),
             repo_totals AS (
                 SELECT repository_id, SUM(bytes) AS total
                 FROM repository_languages
                 WHERE repository_id IN (SELECT id FROM active)
                 GROUP BY repository_id
             )
             SELECT l.language, COUNT(*) AS repos
             FROM repository_languages l
             JOIN repo_totals t ON t.repository_id = l.repository_id
             WHERE l.repository_id IN (SELECT id FROM active)
               AND t.total > 0
               AND (CAST(l.bytes AS REAL) / t.total) >= ?3
             GROUP BY l.language
             ORDER BY repos DESC, l.language ASC",
        )?;

        let rows = stmt.query_map(
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                min_share,
                developer_id
            ],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Median days from a repository being created to its first
    /// package publication, for projects first published in a period.
    ///
    /// A proxy for cadence, not for effort. It only covers projects that
    /// did reach a release, so everything still unreleased is invisible,
    /// which biases it toward projects that shipped quickly.
    ///
    /// Returns `None` when no project in the period can be measured,
    /// which is distinct from a median of zero.
    pub fn median_days_to_first_release(
        &self,
        developer_id: &str,
        period: Period,
    ) -> Result<Option<f64>> {
        let mut stmt = self.conn().prepare(
            "SELECT CAST(julianday(p.first_published_at) - julianday(r.created_at) AS REAL)
             FROM packages p
             JOIN repositories r
               ON r.name_with_owner = p.repo_slug
             WHERE p.first_published_at IS NOT NULL
               AND p.developer_id = ?3
               AND r.developer_id = ?3
               AND r.created_at IS NOT NULL
               AND p.first_published_at >= ?1
               AND p.first_published_at < ?2
               AND julianday(p.first_published_at) >= julianday(r.created_at)",
        )?;
        let rows = stmt.query_map(
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get::<_, f64>(0),
        )?;

        let mut days: Vec<f64> = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        if days.is_empty() {
            return Ok(None);
        }
        days.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        let mid = days.len() / 2;
        Ok(Some(if days.len().is_multiple_of(2) {
            (days[mid - 1] + days[mid]) / 2.0
        } else {
            days[mid]
        }))
    }

    /// Package versions published in a period that are currently yanked.
    ///
    /// Yank status is read at collection time, not at publication, so a
    /// version yanked after collection still reads as live. Yanking
    /// promptly is responsible maintenance, so a rise here is not
    /// straightforwardly bad.
    pub fn yanked_versions_in(&self, developer_id: &str, period: Period) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM events
             WHERE developer_id = ?3
               AND kind IN ('package_version_published', 'package_first_published')
               AND occurred_at >= ?1 AND occurred_at < ?2
               AND payload_json LIKE '%\"yanked\":true%'",
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get(0),
        )?)
    }

    /// All commits on the default branch of the developer's own
    /// repositories in a period, by anyone.
    ///
    /// Restricted to repositories under `owner_login`. Attribution is
    /// collected for third-party repositories too, and including those
    /// would sum entire foreign projects the developer merely
    /// contributed to.
    ///
    /// Reported beside the owner-authored count so the difference is
    /// visible rather than assumed. A repository receiving 500 commits
    /// does not mean its owner authored 500.
    pub fn repository_commits_total_in(
        &self,
        developer_id: &str,
        owner_login: &str,
        period: Period,
    ) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT COALESCE(SUM(
                 CAST(json_extract(payload_json, '$.repository_total') AS INTEGER)
             ), 0)
             FROM events
             WHERE developer_id = ?3
               AND kind = 'repository_commits_attributed'
               AND occurred_at >= ?1 AND occurred_at < ?2
               AND json_extract(payload_json, '$.repository_total') IS NOT NULL
               -- Only repositories the developer owns. Attribution is
               -- also collected for third-party repositories they
               -- contributed to, and summing those counts whole foreign
               -- projects: for one account nixpkgs alone contributed
               -- 189,011 commits, of which the developer authored none.
               AND LOWER(source_id) LIKE ?4 || '/%'",
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id,
                owner_login.to_ascii_lowercase()
            ],
            |r| r.get(0),
        )?)
    }

    /// Median days from opening to closing, for issues closed in a
    /// period.
    ///
    /// Covers only closed issues, so a backlog of old open issues is
    /// invisible here, and self-filed issues closed immediately pull the
    /// median down. Returns `None` when nothing closed, which is
    /// different from a median of zero.
    pub fn median_issue_resolution_days(
        &self,
        developer_id: &str,
        period: Period,
    ) -> Result<Option<f64>> {
        let mut stmt = self.conn().prepare(
            "SELECT CAST(julianday(c.occurred_at) - julianday(o.occurred_at) AS REAL)
             FROM events c
             JOIN events o
               ON o.source_id = c.source_id AND o.kind = 'issue_opened'
             WHERE c.kind = 'issue_closed'
               AND c.developer_id = ?3
               AND o.developer_id = ?3
               AND c.occurred_at >= ?1 AND c.occurred_at < ?2
               AND julianday(c.occurred_at) >= julianday(o.occurred_at)",
        )?;
        let rows = stmt.query_map(
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get::<_, f64>(0),
        )?;

        let mut days: Vec<f64> = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        if days.is_empty() {
            return Ok(None);
        }
        days.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mid = days.len() / 2;
        Ok(Some(if days.len().is_multiple_of(2) {
            (days[mid - 1] + days[mid]) / 2.0
        } else {
            days[mid]
        }))
    }

    /// Issues opened minus issues closed in a period.
    ///
    /// A growing backlog can indicate more users as readily as neglect,
    /// which is why the metric is contextual rather than evaluative.
    pub fn backlog_change_in(&self, developer_id: &str, period: Period) -> Result<i64> {
        let count = |kind: &str| -> Result<i64> {
            Ok(self.conn().query_row(
                "SELECT COUNT(*) FROM events
                 WHERE developer_id = ?4
                   AND kind = ?1 AND occurred_at >= ?2 AND occurred_at < ?3",
                params![
                    kind,
                    period.start.to_rfc3339(),
                    period.end.to_rfc3339(),
                    developer_id
                ],
                |r| r.get(0),
            )?)
        };
        // Only individually collected issues carry a repository and
        // number; the period-total aggregate has an empty repository and
        // would double-count, so it is excluded by source_id shape.
        let opened: i64 = self.conn().query_row(
            "SELECT COUNT(*) FROM events
             WHERE developer_id = ?3
               AND kind = 'issue_opened' AND source_id LIKE '%#%'
               AND occurred_at >= ?1 AND occurred_at < ?2",
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get(0),
        )?;
        Ok(opened - count("issue_closed")?)
    }

    /// Stars gained during a period.
    ///
    /// Counted from dated star events, so this is a genuine period
    /// figure rather than a current total. Stars measure visibility,
    /// not use: a valuable internal tool may have none.
    pub fn stars_gained_in(&self, developer_id: &str, period: Period) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM events
             WHERE developer_id = ?3 AND source_id LIKE 'star:%'
               AND occurred_at >= ?1 AND occurred_at < ?2",
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get(0),
        )?)
    }

    /// Distinct external contributors across the developer's
    /// repositories in a period.
    pub fn external_contributors_in(&self, developer_id: &str, period: Period) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT COUNT(DISTINCT actor_login) FROM events
             WHERE developer_id = ?3 AND source_id LIKE 'contrib:%'
               AND actor_login IS NOT NULL
               AND occurred_at >= ?1 AND occurred_at < ?2",
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get(0),
        )?)
    }

    /// Issues reopened during a period.
    pub fn issues_reopened_in(&self, developer_id: &str, period: Period) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM events
             WHERE developer_id = ?3 AND kind = 'issue_reopened'
               AND occurred_at >= ?1 AND occurred_at < ?2",
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| r.get(0),
        )?)
    }

    /// Record why a specific metric could not be collected.
    ///
    /// Distinct from source coverage: a source can be readable while one
    /// metric within it is not, as when a token reads a star count but
    /// not the dated star history.
    pub fn put_adoption_note(&self, developer_id: &str, metric_id: &str, note: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO metric_notes (developer_id, metric_id, note, recorded_at)
             VALUES (?1,?2,?3,?4)
             ON CONFLICT(developer_id, metric_id) DO UPDATE SET
                 note = excluded.note, recorded_at = excluded.recorded_at",
            params![developer_id, metric_id, note, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    /// A recorded reason a metric could not be collected, if any.
    pub fn metric_note(&self, developer_id: &str, metric_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT note FROM metric_notes WHERE developer_id = ?1 AND metric_id = ?2",
                params![developer_id, metric_id],
                |r| r.get::<_, String>(0),
            )
            .ok())
    }

    /// Commits the developer authored in repositories they own.
    ///
    /// The owner-filtered counterpart to
    /// [`Self::repository_commits_total_in`]. Both must filter
    /// ownership identically, or the pair reports the developer's own
    /// commits as exceeding the repositories' total, which is
    /// impossible: attribution is also collected for third-party
    /// repositories, and summing those into one side of the pair but
    /// not the other inverts it.
    pub fn owned_repository_commits_in(
        &self,
        developer_id: &str,
        owner_login: &str,
        period: Period,
    ) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT COALESCE(SUM(weight), 0) FROM events
             WHERE developer_id = ?3
               AND kind = 'repository_commits_attributed'
               AND occurred_at >= ?1 AND occurred_at < ?2
               AND LOWER(source_id) LIKE ?4 || '/%'",
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id,
                owner_login.to_ascii_lowercase()
            ],
            |r| r.get(0),
        )?)
    }

    /// Total archived repositories.
    ///
    /// A count rather than a period metric: ROI does not yet collect
    /// archive timestamps, so it cannot say when a repository was
    /// archived.
    pub fn repositories_archived_count(&self, developer_id: &str) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM repositories
             WHERE is_archived = 1 AND developer_id = ?1",
            params![developer_id],
            |r| r.get(0),
        )?)
    }

    /// Packages whose first-ever publication falls inside a period.
    pub fn packages_first_published_in(
        &self,
        developer_id: &str,
        period: Period,
    ) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn().prepare(
            "SELECT platform, name FROM packages
             WHERE developer_id = ?3
               AND first_published_at >= ?1 AND first_published_at < ?2
             ORDER BY first_published_at",
        )?;
        let rows = stmt.query_map(
            params![
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                developer_id
            ],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }
}

/// Extract `owner/name` from a declared repository URL.
///
/// Mirrors the adapter-side normalizer so the two cannot drift. Handles
/// the shapes registries actually emit: `git+` prefixes, `.git`
/// suffixes, SSH form, and deep links into a subdirectory.
fn normalize_repo_slug(raw: &str) -> Option<(String, String)> {
    let s = raw.trim();
    let s = s.strip_prefix("git+").unwrap_or(s);

    let rest = if let Some(after) = s.strip_prefix("git@") {
        after.split_once(':').map(|(_host, path)| path)?
    } else {
        s.split_once("://")
            .map(|(_, r)| r)
            .unwrap_or(s)
            .split_once('/')
            .map(|(_host, path)| path)?
    };

    let mut parts = rest.split('/').filter(|p| !p.is_empty());
    let owner = parts.next()?.to_string();
    let name = parts.next()?.trim_end_matches(".git").to_string();

    if owner.is_empty() || name.is_empty() {
        return None;
    }
    Some((owner, name))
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
    fn repository_totals_are_summed_separately_from_owner_commits() {
        let mut store = Store::open_in_memory().unwrap();
        use roi_core::{Actor, Confidence, Event, EventKind, EventPayload};

        let mk = |repo: &str, mine: u32, all: u32| Event {
            id: format!("rc-{repo}"),
            schema_version: 1,
            kind: EventKind::RepositoryCommitsAttributed,
            occurred_at: at(2026, 5, 1),
            platform: SourcePlatform::GitHub,
            source_id: repo.to_string(),
            actor: Some(Actor {
                platform: SourcePlatform::GitHub,
                login: "ducks".into(),
                platform_id: None,
                is_bot: false,
            }),
            project: None,
            payload: EventPayload::Commit {
                repository: repo.to_string(),
                count: mine,
                repository_total: Some(all),
            },
            attribution: Confidence::Verified,
            evidence: vec![],
        };
        // The owner wrote 30 of 500 commits in these repositories.
        store
            .put_events(
                "github:ducks",
                &[mk("ducks/a", 10, 200), mk("ducks/b", 20, 300)],
            )
            .unwrap();

        let p = Period::calendar_year(2026);
        assert_eq!(
            store
                .repository_commits_total_in("github:ducks", "ducks", p)
                .unwrap(),
            500
        );
        assert_eq!(
            store
                .sum_weight(
                    "github:ducks",
                    EventKind::RepositoryCommitsAttributed,
                    p,
                    crate::events::ActorFilter::All
                )
                .unwrap(),
            30,
            "the owner's own commits must stay separate from the repository total"
        );
    }

    #[test]
    fn the_owned_commit_pair_cannot_invert() {
        // The developer's own commits must never exceed the total for
        // the same repositories. Filtering ownership on one side of the
        // pair but not the other made 8,476 "mine" sit above 8,403
        // "by anyone", which is impossible.
        let mut store = Store::open_in_memory().unwrap();
        store
            .put_events(
                "github:ducks",
                &[
                    mk_attributed("ducks/a", 10, 200),
                    mk_attributed("NixOS/nixpkgs", 90, 189_011),
                ],
            )
            .unwrap();

        let p = Period::calendar_year(2026);
        let mine = store
            .owned_repository_commits_in("github:ducks", "ducks", p)
            .unwrap();
        let total = store
            .repository_commits_total_in("github:ducks", "ducks", p)
            .unwrap();

        assert_eq!(mine, 10, "the external repository must not be counted");
        assert_eq!(total, 200);
        assert!(
            mine <= total,
            "own commits cannot exceed the repository total"
        );
    }

    #[test]
    fn a_private_repository_is_refused_rather_than_stored() {
        // Defence in depth. The adapter filters these out, so arriving
        // here is a bug, and a loud error beats a silent skip.
        let store = Store::open_in_memory().unwrap();
        let mut r = repo("ducks/secret", Some(at(2026, 1, 1)), false);
        r.is_private = true;

        assert!(matches!(
            store.put_repository("github:ducks", &r),
            Err(StorageError::PrivateDataRejected(_))
        ));

        let n: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM repositories", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "no trace of the private repository may remain");
    }

    #[test]
    fn repositories_upsert_rather_than_duplicate() {
        let store = Store::open_in_memory().unwrap();
        let a = store
            .put_repository(
                "github:ducks",
                &repo("ducks/roi", Some(at(2026, 12, 9)), false),
            )
            .unwrap();
        let b = store
            .put_repository(
                "github:ducks",
                &repo("ducks/roi", Some(at(2026, 12, 9)), false),
            )
            .unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn creation_query_respects_period_and_excludes_forks() {
        let store = Store::open_in_memory().unwrap();
        store
            .put_repository(
                "github:ducks",
                &repo("ducks/new", Some(at(2026, 3, 1)), false),
            )
            .unwrap();
        store
            .put_repository(
                "github:ducks",
                &repo("ducks/old", Some(at(2025, 3, 1)), false),
            )
            .unwrap();
        store
            .put_repository(
                "github:ducks",
                &repo("ducks/forked", Some(at(2026, 4, 1)), true),
            )
            .unwrap();

        let created = store
            .repositories_created_in("github:ducks", Period::calendar_year(2026))
            .unwrap();
        assert_eq!(created, vec!["ducks/new".to_string()]);
    }

    #[test]
    fn maintenance_population_is_repos_predating_the_period() {
        let store = Store::open_in_memory().unwrap();
        store
            .put_repository(
                "github:ducks",
                &repo("ducks/old", Some(at(2024, 1, 1)), false),
            )
            .unwrap();
        store
            .put_repository(
                "github:ducks",
                &repo("ducks/new", Some(at(2026, 1, 1)), false),
            )
            .unwrap();

        let existing = store
            .repositories_existing_before("github:ducks", Period::calendar_year(2026))
            .unwrap();
        assert_eq!(existing, vec!["ducks/old".to_string()]);
    }

    #[test]
    fn entering_a_registry_counts_only_the_first_time() {
        let store = Store::open_in_memory().unwrap();
        // crates.io entered in 2025, then used again in 2026.
        store
            .put_package(
                "github:ducks",
                SourcePlatform::CratesIo,
                "jobl",
                None,
                Some(at(2025, 12, 14)),
            )
            .unwrap();
        store
            .put_package(
                "github:ducks",
                SourcePlatform::CratesIo,
                "pg-bus",
                None,
                Some(at(2026, 10, 5)),
            )
            .unwrap();
        // RubyGems entered in 2026.
        store
            .put_package(
                "github:ducks",
                SourcePlatform::RubyGems,
                "yaml-janitor",
                None,
                Some(at(2026, 3, 1)),
            )
            .unwrap();

        let in_2025 = store
            .ecosystems_entered_in("github:ducks", Period::calendar_year(2025))
            .unwrap();
        assert_eq!(in_2025, vec!["crates.io".to_string()]);

        let in_2026 = store
            .ecosystems_entered_in("github:ducks", Period::calendar_year(2026))
            .unwrap();
        assert_eq!(
            in_2026,
            vec!["rubygems".to_string()],
            "publishing again to a familiar registry is not entering it"
        );
    }

    #[test]
    fn a_marginal_language_is_below_the_threshold() {
        let store = Store::open_in_memory().unwrap();
        let id = store
            .put_repository(
                "github:ducks",
                &repo("ducks/thing", Some(at(2024, 1, 1)), false),
            )
            .unwrap();
        store.put_repository_language(id, "Rust", 100_000).unwrap();
        // A generated config file, well under any sane threshold.
        store
            .put_repository_language(id, "Dockerfile", 300)
            .unwrap();

        let mut store = store;
        store
            .put_events(
                "github:ducks",
                &[repo_commit_event("ducks/thing", at(2026, 5, 1), 10, false)],
            )
            .unwrap();

        let langs = store
            .languages_used_in("github:ducks", Period::calendar_year(2026), 0.05)
            .unwrap();
        assert_eq!(langs, vec![("Rust".to_string(), 1)]);
    }

    #[test]
    fn a_language_used_widely_but_in_small_amounts_still_counts() {
        // The failure this guards: Nix appears in 78 repositories of the
        // reference account but under 1% of total bytes, because one
        // large Rust project dominates. Judging share per repository
        // keeps it, because breadth is about how widely a language is
        // used rather than how many bytes it occupies.
        let store = Store::open_in_memory().unwrap();

        // One enormous Rust repository.
        let big = store
            .put_repository(
                "github:ducks",
                &repo("ducks/big", Some(at(2024, 1, 1)), false),
            )
            .unwrap();
        store
            .put_repository_language(big, "Rust", 10_000_000)
            .unwrap();

        // Three small repositories that are mostly Nix.
        for i in 0..3 {
            let id = store
                .put_repository(
                    "github:ducks",
                    &repo(&format!("ducks/small{i}"), Some(at(2024, 1, 1)), false),
                )
                .unwrap();
            store.put_repository_language(id, "Nix", 5_000).unwrap();
        }

        let mut store = store;
        let mut events = vec![repo_commit_event("ducks/big", at(2026, 5, 1), 10, false)];
        for i in 0..3 {
            events.push(repo_commit_event(
                &format!("ducks/small{i}"),
                at(2026, 5, 1),
                5,
                false,
            ));
        }
        store.put_events("github:ducks", &events).unwrap();

        let langs = store
            .languages_used_in("github:ducks", Period::calendar_year(2026), 0.05)
            .unwrap();

        // Nix is 0.15% of all bytes but 100% of three repositories.
        assert_eq!(langs, vec![("Nix".to_string(), 3), ("Rust".to_string(), 1)]);
    }

    #[test]
    fn languages_come_only_from_repositories_worked_on_in_the_period() {
        let store = Store::open_in_memory().unwrap();
        let worked = store
            .put_repository(
                "github:ducks",
                &repo("ducks/active", Some(at(2024, 1, 1)), false),
            )
            .unwrap();
        let idle = store
            .put_repository(
                "github:ducks",
                &repo("ducks/idle", Some(at(2024, 1, 1)), false),
            )
            .unwrap();
        store
            .put_repository_language(worked, "Rust", 50_000)
            .unwrap();
        store
            .put_repository_language(idle, "Haskell", 50_000)
            .unwrap();

        let mut store = store;
        store
            .put_events(
                "github:ducks",
                &[repo_commit_event("ducks/active", at(2026, 5, 1), 10, false)],
            )
            .unwrap();

        let langs = store
            .languages_used_in("github:ducks", Period::calendar_year(2026), 0.05)
            .unwrap();
        assert_eq!(
            langs,
            vec![("Rust".to_string(), 1)],
            "a repository untouched in the period says nothing about it"
        );
    }

    #[test]
    fn no_activity_yields_no_languages_rather_than_dividing_by_zero() {
        let store = Store::open_in_memory().unwrap();
        assert!(
            store
                .languages_used_in("github:ducks", Period::calendar_year(2026), 0.05)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn packages_first_published_is_period_scoped() {
        let store = Store::open_in_memory().unwrap();
        // Mirrors the reference account: jobl first published 2025-12-14,
        // pg-bus first published 2026-10-05.
        store
            .put_package(
                "github:ducks",
                SourcePlatform::CratesIo,
                "jobl",
                Some("https://github.com/ducks/jobl"),
                Some(at(2025, 12, 14)),
            )
            .unwrap();
        store
            .put_package(
                "github:ducks",
                SourcePlatform::CratesIo,
                "pg-bus",
                Some("https://github.com/ducks/pg-bus"),
                Some(at(2026, 10, 5)),
            )
            .unwrap();

        let in_2026 = store
            .packages_first_published_in("github:ducks", Period::calendar_year(2026))
            .unwrap();
        assert_eq!(in_2026.len(), 1);
        assert_eq!(in_2026[0].1, "pg-bus");
    }

    fn mk_attributed(repo: &str, mine: u32, total: u32) -> roi_core::Event {
        use roi_core::{Actor, Confidence, Event, EventKind, EventPayload};
        Event {
            id: format!("attr-{repo}"),
            schema_version: 1,
            kind: EventKind::RepositoryCommitsAttributed,
            occurred_at: at(2026, 5, 1),
            platform: SourcePlatform::GitHub,
            source_id: repo.to_string(),
            actor: Some(Actor {
                platform: SourcePlatform::GitHub,
                login: "ducks".into(),
                platform_id: None,
                is_bot: false,
            }),
            project: None,
            payload: EventPayload::Commit {
                repository: repo.to_string(),
                count: mine,
                repository_total: Some(total),
            },
            attribution: Confidence::Verified,
            evidence: vec![],
        }
    }

    fn repo_commit_event(
        repo: &str,
        when: DateTime<Utc>,
        count: u32,
        bot: bool,
    ) -> roi_core::Event {
        use roi_core::{Actor, Confidence, Event, EventKind, EventPayload};
        Event {
            id: Event::derive_id(
                SourcePlatform::GitHub,
                EventKind::RepositoryCommitsAttributed,
                repo,
                when,
            ),
            schema_version: 1,
            kind: EventKind::RepositoryCommitsAttributed,
            occurred_at: when,
            platform: SourcePlatform::GitHub,
            source_id: repo.to_string(),
            actor: Some(Actor {
                platform: SourcePlatform::GitHub,
                login: if bot {
                    "dependabot[bot]".into()
                } else {
                    "ducks".into()
                },
                platform_id: None,
                is_bot: bot,
            }),
            project: None,
            payload: EventPayload::Commit {
                repository: repo.to_string(),
                count,
                repository_total: Some(count),
            },
            attribution: Confidence::Verified,
            evidence: vec![],
        }
    }

    #[test]
    fn maintenance_requires_the_commit_threshold() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .put_repository(
                "github:ducks",
                &repo("ducks/old", Some(at(2024, 1, 1)), false),
            )
            .unwrap();
        store
            .put_repository(
                "github:ducks",
                &repo("ducks/barely", Some(at(2024, 1, 1)), false),
            )
            .unwrap();

        store
            .put_events(
                "github:ducks",
                &[
                    repo_commit_event("ducks/old", at(2026, 5, 1), 40, false),
                    // One commit is below the threshold.
                    repo_commit_event("ducks/barely", at(2026, 5, 1), 1, false),
                ],
            )
            .unwrap();

        let maintained = store
            .repositories_maintained_in("github:ducks", Period::calendar_year(2026), 3)
            .unwrap();
        assert_eq!(maintained.len(), 1);
        assert_eq!(maintained[0].0, "ducks/old");
    }

    #[test]
    fn a_single_bot_dependency_bump_does_not_count_as_maintenance() {
        // The reason the threshold and the bot filter both exist.
        let mut store = Store::open_in_memory().unwrap();
        store
            .put_repository(
                "github:ducks",
                &repo("ducks/stale", Some(at(2024, 1, 1)), false),
            )
            .unwrap();
        store
            .put_events(
                "github:ducks",
                &[repo_commit_event("ducks/stale", at(2026, 5, 1), 12, true)],
            )
            .unwrap();

        let maintained = store
            .repositories_maintained_in("github:ducks", Period::calendar_year(2026), 3)
            .unwrap();
        assert!(
            maintained.is_empty(),
            "bot commits must not qualify a project as maintained"
        );
    }

    #[test]
    fn a_repository_created_inside_the_period_is_new_work_not_maintenance() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .put_repository(
                "github:ducks",
                &repo("ducks/fresh", Some(at(2026, 2, 1)), false),
            )
            .unwrap();
        store
            .put_events(
                "github:ducks",
                &[repo_commit_event("ducks/fresh", at(2026, 5, 1), 100, false)],
            )
            .unwrap();

        let maintained = store
            .repositories_maintained_in("github:ducks", Period::calendar_year(2026), 3)
            .unwrap();
        assert!(maintained.is_empty());
    }

    #[test]
    fn a_repository_with_no_commits_in_the_period_is_not_a_contribution() {
        // Attribution is queried for every repository the developer was
        // ever active in, so a zero in one period must not count as
        // having contributed during it.
        let mut store = Store::open_in_memory().unwrap();
        store
            .put_events(
                "github:ducks",
                &[
                    repo_commit_event("someone/active", at(2026, 5, 1), 12, false),
                    repo_commit_event("someone/dormant", at(2026, 5, 1), 0, false),
                ],
            )
            .unwrap();

        let (_own, external) = store
            .repositories_touched_in("github:ducks", Period::calendar_year(2026), "ducks")
            .unwrap();
        assert_eq!(external, 1, "only the repository with commits counts");
    }

    #[test]
    fn touched_repositories_split_own_from_external() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .put_events(
                "github:ducks",
                &[
                    repo_commit_event("ducks/mine", at(2026, 5, 1), 10, false),
                    repo_commit_event("discourse/discourse", at(2026, 5, 2), 62, false),
                    repo_commit_event("discourse/discourse-kanban", at(2026, 5, 3), 4, false),
                ],
            )
            .unwrap();

        let (own, external) = store
            .repositories_touched_in("github:ducks", Period::calendar_year(2026), "ducks")
            .unwrap();
        assert_eq!(own, 1);
        assert_eq!(external, 2);
    }

    #[test]
    fn time_to_first_release_is_measured_from_repository_creation() {
        let store = Store::open_in_memory().unwrap();
        store
            .put_repository(
                "github:ducks",
                &repo("ducks/fast", Some(at(2026, 1, 1)), false),
            )
            .unwrap();
        store
            .put_repository(
                "github:ducks",
                &repo("ducks/slow", Some(at(2026, 1, 1)), false),
            )
            .unwrap();

        // Ten days and thirty days: median of two is their mean.
        store
            .put_package(
                "github:ducks",
                SourcePlatform::CratesIo,
                "fast",
                Some("https://github.com/ducks/fast"),
                Some(at(2026, 1, 11)),
            )
            .unwrap();
        store
            .put_package(
                "github:ducks",
                SourcePlatform::CratesIo,
                "slow",
                Some("https://github.com/ducks/slow"),
                Some(at(2026, 1, 31)),
            )
            .unwrap();

        let median = store
            .median_days_to_first_release("github:ducks", Period::calendar_year(2026))
            .unwrap()
            .unwrap();
        assert!((median - 20.0).abs() < 0.01, "got {median}");
    }

    #[test]
    fn no_measurable_project_yields_none_rather_than_zero() {
        // A median of zero would claim same-day releases. None says
        // there was nothing to measure, which is a different fact.
        let store = Store::open_in_memory().unwrap();
        assert_eq!(
            store
                .median_days_to_first_release("github:ducks", Period::calendar_year(2026))
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_package_declaring_no_repository_cannot_be_timed() {
        let store = Store::open_in_memory().unwrap();
        store
            .put_package(
                "github:ducks",
                SourcePlatform::CratesIo,
                "orphan",
                None,
                Some(at(2026, 6, 1)),
            )
            .unwrap();
        assert_eq!(
            store
                .median_days_to_first_release("github:ducks", Period::calendar_year(2026))
                .unwrap(),
            None,
            "four crates in the reference account declare no repository"
        );
    }

    #[test]
    fn a_repository_url_is_normalized_once_at_write_time() {
        let store = Store::open_in_memory().unwrap();
        for (url, expected) in [
            ("https://github.com/ducks/a.git", "ducks/a"),
            ("git+https://github.com/ducks/b.git", "ducks/b"),
            ("git@github.com:ducks/c.git", "ducks/c"),
            ("https://github.com/ducks/d/tree/main/sub", "ducks/d"),
        ] {
            store
                .put_package(
                    "github:ducks",
                    SourcePlatform::CratesIo,
                    expected,
                    Some(url),
                    None,
                )
                .unwrap();
            let slug: Option<String> = store
                .conn()
                .query_row(
                    "SELECT repo_slug FROM packages WHERE name = ?1",
                    params![expected],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(slug.as_deref(), Some(expected), "url {url}");
        }
    }

    #[test]
    fn a_yanked_version_is_counted_and_a_live_one_is_not() {
        let mut store = Store::open_in_memory().unwrap();
        use roi_core::{Confidence, Event, EventKind, EventPayload};

        let mk = |name: &str, yanked: bool| Event {
            id: format!("v-{name}"),
            schema_version: 1,
            kind: EventKind::PackageVersionPublished,
            occurred_at: at(2026, 5, 1),
            platform: SourcePlatform::CratesIo,
            source_id: name.to_string(),
            actor: None,
            project: None,
            payload: EventPayload::PackageVersion {
                package: name.to_string(),
                version: "1.0.0".into(),
                is_prerelease: false,
                yanked,
                published_by: None,
            },
            attribution: Confidence::Verified,
            evidence: vec![],
        };
        store
            .put_events("github:ducks", &[mk("good", false), mk("bad", true)])
            .unwrap();

        assert_eq!(
            store
                .yanked_versions_in("github:ducks", Period::calendar_year(2026))
                .unwrap(),
            1
        );
    }

    #[test]
    fn a_package_with_no_declared_repository_is_still_stored() {
        // Four crates in the reference account declare no repository.
        let store = Store::open_in_memory().unwrap();
        store
            .put_package(
                "github:ducks",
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
