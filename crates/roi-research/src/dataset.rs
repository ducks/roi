//! Persisting analyzed accounts into the research dataset.
//!
//! An account is one developer however many times it is searched for.
//! Identity is keyed on the provider's stable numeric id, so a rename
//! does not create a second developer and a reused handle cannot inherit
//! someone else's history.

use chrono::{DateTime, Utc};
use roi_core::Period;
use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;
use crate::eligibility::Eligibility;

/// How an account entered the dataset.
///
/// Searching for someone is not volunteering, and the distinction is
/// recorded so a report can never imply the stronger claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    /// Submitted by a visitor who may not be the owner.
    VisitorSubmitted,
    /// Submitted by someone who has verified they own it.
    OwnerSubmitted,
    /// Seeded by the operator, for example for a case study.
    OperatorSeeded,
}

impl Provenance {
    pub fn slug(&self) -> &'static str {
        match self {
            Provenance::VisitorSubmitted => "visitor_submitted",
            Provenance::OwnerSubmitted => "owner_submitted",
            Provenance::OperatorSeeded => "operator_seeded",
        }
    }
}

/// Register or update a canonical account.
///
/// Returns the canonical id. Repeated analyses of one account update the
/// same row rather than inflating the participant count.
pub fn upsert_account(
    conn: &Connection,
    platform: &str,
    provider_account_id: &str,
    login: &str,
    account_created_at: Option<DateTime<Utc>>,
    provenance: Provenance,
) -> Result<i64> {
    let now = Utc::now().to_rfc3339();

    conn.execute(
        "INSERT INTO canonical_accounts
             (platform, provider_account_id, current_login, account_created_at,
              first_analyzed_at, last_analyzed_at)
         VALUES (?1,?2,?3,?4,?5,?5)
         ON CONFLICT(platform, provider_account_id) DO UPDATE SET
             current_login = excluded.current_login,
             account_created_at = COALESCE(excluded.account_created_at,
                                           canonical_accounts.account_created_at),
             last_analyzed_at = excluded.last_analyzed_at",
        params![
            platform,
            provider_account_id,
            login,
            account_created_at.map(|d| d.to_rfc3339()),
            now
        ],
    )?;

    let id: i64 = conn.query_row(
        "SELECT id FROM canonical_accounts WHERE platform = ?1 AND provider_account_id = ?2",
        params![platform, provider_account_id],
        |r| r.get(0),
    )?;

    // Record the login so an old URL still resolves after a rename.
    conn.execute(
        "INSERT INTO account_login_history (canonical_id, login, first_seen_at, last_seen_at)
         VALUES (?1,?2,?3,?3)
         ON CONFLICT(canonical_id, login) DO UPDATE SET last_seen_at = excluded.last_seen_at",
        params![id, login, now],
    )?;

    // Provenance is written once. A later visitor search must not
    // downgrade an owner-submitted account, and must not upgrade one
    // either.
    conn.execute(
        "INSERT INTO account_provenance (canonical_id, submitted_by, submitted_at)
         VALUES (?1,?2,?3)
         ON CONFLICT(canonical_id) DO NOTHING",
        params![id, provenance.slug(), now],
    )?;

    Ok(id)
}

/// Resolve a login to a canonical id, including past logins.
pub fn resolve_login(conn: &Connection, platform: &str, login: &str) -> Result<Option<i64>> {
    // Current login first.
    if let Some(id) = conn
        .query_row(
            "SELECT id FROM canonical_accounts
             WHERE platform = ?1 AND current_login = ?2 COLLATE NOCASE",
            params![platform, login],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        return Ok(Some(id));
    }

    // Then any login the account was previously seen under.
    Ok(conn
        .query_row(
            "SELECT h.canonical_id FROM account_login_history h
             JOIN canonical_accounts a ON a.id = h.canonical_id
             WHERE a.platform = ?1 AND h.login = ?2 COLLATE NOCASE
             ORDER BY h.last_seen_at DESC LIMIT 1",
            params![platform, login],
            |r| r.get::<_, i64>(0),
        )
        .optional()?)
}

/// Record one account's eligibility for one metric.
pub fn put_eligibility(
    conn: &Connection,
    canonical_id: i64,
    metric_id: &str,
    baseline: Period,
    comparison: Period,
    eligibility: &Eligibility,
) -> Result<()> {
    let (eligible, reason, b_val, c_val) = match eligibility {
        Eligibility::Eligible {
            baseline,
            comparison,
        } => (1, None, Some(*baseline), Some(*comparison)),
        // Counted, but with no multiplier. Stored as eligible with a
        // zero baseline so aggregation can find it, and the reason field
        // records why it is a distinct population.
        Eligibility::ZeroBaseline { comparison } => (
            1,
            Some("zero baseline: counted as new activity, no multiplier".to_string()),
            Some(0.0),
            Some(*comparison),
        ),
        Eligibility::Ineligible(r) => (
            0,
            Some(serde_json::to_string(r).unwrap_or_default()),
            None,
            None,
        ),
    };

    conn.execute(
        "INSERT INTO research_eligibility
             (canonical_id, metric_id, baseline_start, comparison_start, eligible,
              reason, baseline_value, comparison_value, evaluated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(canonical_id, metric_id, baseline_start, comparison_start)
         DO UPDATE SET
             eligible = excluded.eligible,
             reason = excluded.reason,
             baseline_value = excluded.baseline_value,
             comparison_value = excluded.comparison_value,
             evaluated_at = excluded.evaluated_at",
        params![
            canonical_id,
            metric_id,
            baseline.start.to_rfc3339(),
            comparison.start.to_rfc3339(),
            eligible,
            reason,
            b_val,
            c_val,
            Utc::now().to_rfc3339()
        ],
    )?;
    Ok(())
}

/// Load every account's eligibility for one metric and period pair.
///
/// Excluded accounts are left out by the join, so a removal request
/// takes effect on future aggregates without rewriting history.
pub fn eligibility_for_metric(
    conn: &Connection,
    metric_id: &str,
    baseline: Period,
    comparison: Period,
) -> Result<Vec<Eligibility>> {
    let mut stmt = conn.prepare(
        "SELECT e.eligible, e.reason, e.baseline_value, e.comparison_value
         FROM research_eligibility e
         JOIN canonical_accounts a ON a.id = e.canonical_id
         LEFT JOIN exclusions x
             ON x.platform = a.platform
            AND (x.provider_account_id = a.provider_account_id
                 OR x.login = a.current_login COLLATE NOCASE)
         WHERE e.metric_id = ?1
           AND e.baseline_start = ?2
           AND e.comparison_start = ?3
           AND x.id IS NULL",
    )?;

    let rows = stmt.query_map(
        params![
            metric_id,
            baseline.start.to_rfc3339(),
            comparison.start.to_rfc3339()
        ],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<f64>>(2)?,
                r.get::<_, Option<f64>>(3)?,
            ))
        },
    )?;

    let mut out = Vec::new();
    for row in rows {
        let (eligible, reason, b, c) = row?;
        out.push(match (eligible, b, c) {
            // A stored baseline of exactly zero is the zero-baseline
            // population, which has no multiplier.
            (1, Some(0.0), Some(c)) => Eligibility::ZeroBaseline { comparison: c },
            (1, Some(b), Some(c)) => Eligibility::Eligible {
                baseline: b,
                comparison: c,
            },
            _ => Eligibility::Ineligible(
                reason
                    .as_deref()
                    .and_then(|r| serde_json::from_str(r).ok())
                    .unwrap_or(crate::eligibility::IneligibilityReason::MissingData {
                        detail: "not recorded".into(),
                    }),
            ),
        });
    }
    Ok(out)
}

/// One row in the public directory of analyzed accounts.
#[derive(Debug, Clone, PartialEq)]
pub struct DirectoryEntry {
    pub login: String,
    pub analyzed_at: Option<DateTime<Utc>>,
    /// Whether the owner has proven they control the account. Most
    /// entries are visitor-submitted, and the directory says so rather
    /// than implying participation.
    pub owner_verified: bool,
    /// Whether the owner opted into public discovery. Distinct from
    /// being listed, so a participant can be marked as such.
    pub opted_in: bool,
    /// How many catalog metrics this account has comparable data for.
    ///
    /// A coverage figure, not an achievement: it says how much of the
    /// report is answerable, not how much the developer did. An account
    /// with thin history scores low here regardless of its activity.
    pub metrics_comparable: i64,
    /// Commits authored in the comparison period, where comparable.
    ///
    /// Shown because it is the figure a visitor most expects, and
    /// because a directory with no numbers gives no sense of whether an
    /// account is worth opening. Deliberately the raw period count
    /// rather than a change multiplier: a multiplier column sorts into a
    /// ranking of who improved most, which is a stated non-goal.
    pub commits_comparison: Option<f64>,
}

/// Accounts in the public directory, newest analysis first.
///
/// Excluded accounts are omitted by the join, so a removal request takes
/// effect here immediately.
///
/// Deliberately returns no metric values. The directory answers "has
/// this account been analyzed" rather than "who changed the most",
/// because a column of multipliers beside names sorts into a ranking,
/// and ranking developers is a stated non-goal.
pub fn directory(conn: &Connection, limit: i64, offset: i64) -> Result<Vec<DirectoryEntry>> {
    let mut stmt = conn.prepare(
        "SELECT a.current_login,
                a.last_analyzed_at,
                p.owner_verified_at IS NOT NULL AS verified,
                COALESCE(r.consent_public_profile, 0) AS opted_in,
                (SELECT COUNT(*) FROM research_eligibility e
                  WHERE e.canonical_id = a.id AND e.eligible = 1) AS comparable,
                (SELECT e.comparison_value FROM research_eligibility e
                  WHERE e.canonical_id = a.id
                    AND e.metric_id = 'commits_authored'
                    AND e.eligible = 1
                  LIMIT 1) AS commits
         FROM canonical_accounts a
         LEFT JOIN account_provenance p ON p.canonical_id = a.id
         LEFT JOIN research_participants r
                ON r.canonical_id = a.id AND r.withdrawn_at IS NULL
         LEFT JOIN exclusions x
                ON x.platform = a.platform
               AND (x.provider_account_id = a.provider_account_id
                    OR x.login = a.current_login COLLATE NOCASE)
         WHERE x.id IS NULL
         ORDER BY a.last_analyzed_at DESC, a.current_login ASC
         LIMIT ?1 OFFSET ?2",
    )?;

    let rows = stmt.query_map(params![limit, offset], |r| {
        Ok(DirectoryEntry {
            login: r.get(0)?,
            analyzed_at: r
                .get::<_, Option<String>>(1)?
                .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
                .map(|d| d.with_timezone(&Utc)),
            owner_verified: r.get::<_, i64>(2)? != 0,
            opted_in: r.get::<_, i64>(3)? != 0,
            metrics_comparable: r.get(4)?,
            commits_comparison: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// Total accounts listable in the directory, for pagination.
pub fn directory_count(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM canonical_accounts a
         LEFT JOIN exclusions x
                ON x.platform = a.platform
               AND (x.provider_account_id = a.provider_account_id
                    OR x.login = a.current_login COLLATE NOCASE)
         WHERE x.id IS NULL",
        [],
        |r| r.get(0),
    )?)
}

/// Population counts for a snapshot. Each is a distinct population.
pub fn population_counts(conn: &Connection) -> Result<PopulationCounts> {
    let one = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };

    Ok(PopulationCounts {
        analyzed: one("SELECT COUNT(*) FROM canonical_accounts a
             LEFT JOIN exclusions x ON x.login = a.current_login COLLATE NOCASE
             WHERE x.id IS NULL"),
        comparable: one(
            "SELECT COUNT(DISTINCT canonical_id) FROM research_eligibility WHERE eligible = 1",
        ),
        owners_verified: one(
            "SELECT COUNT(*) FROM account_provenance WHERE owner_verified_at IS NOT NULL",
        ),
        participants: one("SELECT COUNT(*) FROM research_participants
             WHERE withdrawn_at IS NULL AND consent_aggregate = 1"),
        ai_usage_known: one(
            "SELECT COUNT(DISTINCT canonical_id) FROM self_reported_context
             WHERE ai_usage_level != 'unknown'",
        ),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopulationCounts {
    pub analyzed: i64,
    pub comparable: i64,
    pub owners_verified: i64,
    pub participants: i64,
    pub ai_usage_known: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use roi_storage::Store;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    #[test]
    fn repeated_searches_do_not_inflate_the_account_count() {
        let s = store();
        let conn = s.connection();

        let a = upsert_account(
            conn,
            "github",
            "868959",
            "ducks",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        let b = upsert_account(
            conn,
            "github",
            "868959",
            "ducks",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        let c = upsert_account(
            conn,
            "github",
            "868959",
            "ducks",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();

        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_eq!(population_counts(conn).unwrap().analyzed, 1);
    }

    #[test]
    fn a_rename_updates_one_account_rather_than_creating_a_second() {
        let s = store();
        let conn = s.connection();

        let first = upsert_account(
            conn,
            "github",
            "868959",
            "oldname",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        let after = upsert_account(
            conn,
            "github",
            "868959",
            "newname",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();

        assert_eq!(first, after, "the stable id is the identity");
        assert_eq!(population_counts(conn).unwrap().analyzed, 1);

        // Both the new and the old URL resolve.
        assert_eq!(
            resolve_login(conn, "github", "newname").unwrap(),
            Some(first)
        );
        assert_eq!(
            resolve_login(conn, "github", "oldname").unwrap(),
            Some(first),
            "an old link must not break"
        );
    }

    #[test]
    fn a_reused_handle_does_not_inherit_another_accounts_history() {
        let s = store();
        let conn = s.connection();

        let original = upsert_account(
            conn,
            "github",
            "111",
            "ducks",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        // The handle is released and taken by a different account.
        let newcomer = upsert_account(
            conn,
            "github",
            "222",
            "ducks",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();

        assert_ne!(original, newcomer, "different ids are different developers");
        assert_eq!(population_counts(conn).unwrap().analyzed, 2);
    }

    #[test]
    fn provenance_is_written_once_and_not_downgraded() {
        let s = store();
        let conn = s.connection();

        let id = upsert_account(
            conn,
            "github",
            "1",
            "owner",
            None,
            Provenance::OwnerSubmitted,
        )
        .unwrap();
        // A later anonymous search must not overwrite the stronger record.
        upsert_account(
            conn,
            "github",
            "1",
            "owner",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();

        let recorded: String = conn
            .query_row(
                "SELECT submitted_by FROM account_provenance WHERE canonical_id = ?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(recorded, "owner_submitted");
    }

    #[test]
    fn login_resolution_is_case_insensitive() {
        let s = store();
        let conn = s.connection();
        let id = upsert_account(
            conn,
            "github",
            "1",
            "Ducks",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        assert_eq!(resolve_login(conn, "github", "DUCKS").unwrap(), Some(id));
    }

    #[test]
    fn an_unknown_login_resolves_to_nothing() {
        let s = store();
        assert_eq!(
            resolve_login(s.connection(), "github", "nobody").unwrap(),
            None
        );
    }

    #[test]
    fn eligibility_round_trips_including_the_zero_baseline_case() {
        let s = store();
        let conn = s.connection();
        let id = upsert_account(
            conn,
            "github",
            "1",
            "ducks",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        let b = Period::calendar_year(2025);
        let c = Period::calendar_year(2026);

        put_eligibility(
            conn,
            id,
            "commits_authored",
            b,
            c,
            &Eligibility::Eligible {
                baseline: 1364.0,
                comparison: 8552.0,
            },
        )
        .unwrap();
        put_eligibility(
            conn,
            id,
            "packages_first_published",
            b,
            c,
            &Eligibility::ZeroBaseline { comparison: 23.0 },
        )
        .unwrap();

        let commits = eligibility_for_metric(conn, "commits_authored", b, c).unwrap();
        assert_eq!(commits.len(), 1);
        assert_eq!(
            commits[0].ratio().map(|r| (r * 10.0).round() / 10.0),
            Some(6.3)
        );

        let packages = eligibility_for_metric(conn, "packages_first_published", b, c).unwrap();
        assert_eq!(packages[0], Eligibility::ZeroBaseline { comparison: 23.0 });
        assert!(
            packages[0].ratio().is_none(),
            "zero baseline has no multiplier"
        );
    }

    #[test]
    fn re_evaluating_updates_rather_than_duplicating() {
        let s = store();
        let conn = s.connection();
        let id = upsert_account(
            conn,
            "github",
            "1",
            "ducks",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        let b = Period::calendar_year(2025);
        let c = Period::calendar_year(2026);

        put_eligibility(
            conn,
            id,
            "m",
            b,
            c,
            &Eligibility::Eligible {
                baseline: 1.0,
                comparison: 2.0,
            },
        )
        .unwrap();
        put_eligibility(
            conn,
            id,
            "m",
            b,
            c,
            &Eligibility::Eligible {
                baseline: 10.0,
                comparison: 30.0,
            },
        )
        .unwrap();

        let rows = eligibility_for_metric(conn, "m", b, c).unwrap();
        assert_eq!(rows.len(), 1, "a refresh must update, not append");
        assert_eq!(rows[0].ratio(), Some(3.0));
    }

    #[test]
    fn an_excluded_account_leaves_future_aggregates() {
        let s = store();
        let conn = s.connection();
        let b = Period::calendar_year(2025);
        let c = Period::calendar_year(2026);

        let keep = upsert_account(
            conn,
            "github",
            "1",
            "keeper",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        let remove = upsert_account(
            conn,
            "github",
            "2",
            "leaver",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        for id in [keep, remove] {
            put_eligibility(
                conn,
                id,
                "m",
                b,
                c,
                &Eligibility::Eligible {
                    baseline: 1.0,
                    comparison: 2.0,
                },
            )
            .unwrap();
        }
        assert_eq!(eligibility_for_metric(conn, "m", b, c).unwrap().len(), 2);

        conn.execute(
            "INSERT INTO exclusions (platform, provider_account_id, login, reason, requested_at)
             VALUES ('github','2','leaver','owner request',?1)",
            params![Utc::now().to_rfc3339()],
        )
        .unwrap();

        assert_eq!(
            eligibility_for_metric(conn, "m", b, c).unwrap().len(),
            1,
            "a removal must drop the account from future aggregates"
        );
        assert_eq!(population_counts(conn).unwrap().analyzed, 1);
    }

    #[test]
    fn the_directory_lists_analyzed_accounts() {
        let s = store();
        let conn = s.connection();
        upsert_account(
            conn,
            "github",
            "1",
            "alpha",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        upsert_account(
            conn,
            "github",
            "2",
            "beta",
            None,
            Provenance::OwnerSubmitted,
        )
        .unwrap();

        let entries = directory(conn, 50, 0).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(directory_count(conn).unwrap(), 2);
        // Neither has verified ownership or opted in, and the directory
        // must not imply otherwise.
        assert!(entries.iter().all(|e| !e.owner_verified && !e.opted_in));
        // No analysis yet, so no figures to show.
        assert!(entries.iter().all(|e| e.metrics_comparable == 0));
        assert!(entries.iter().all(|e| e.commits_comparison.is_none()));
    }

    #[test]
    fn an_excluded_account_disappears_from_the_directory() {
        let s = store();
        let conn = s.connection();
        upsert_account(
            conn,
            "github",
            "1",
            "keeper",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        upsert_account(
            conn,
            "github",
            "2",
            "leaver",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();

        conn.execute(
            "INSERT INTO exclusions (platform, provider_account_id, login, reason, requested_at)
             VALUES ('github','2','leaver','owner request',?1)",
            params![Utc::now().to_rfc3339()],
        )
        .unwrap();

        let entries = directory(conn, 50, 0).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].login, "keeper");
        assert_eq!(directory_count(conn).unwrap(), 1);
    }

    #[test]
    fn a_verified_owner_who_opted_in_is_marked_as_such() {
        let s = store();
        let conn = s.connection();
        let id = upsert_account(
            conn,
            "github",
            "1",
            "owner",
            None,
            Provenance::OwnerSubmitted,
        )
        .unwrap();
        conn.execute(
            "UPDATE account_provenance SET owner_verified_at = ?1 WHERE canonical_id = ?2",
            params![Utc::now().to_rfc3339(), id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO research_participants
                 (canonical_id, joined_at, consent_aggregate, consent_public_profile)
             VALUES (?1, ?2, 1, 1)",
            params![id, Utc::now().to_rfc3339()],
        )
        .unwrap();

        let e = &directory(conn, 50, 0).unwrap()[0];
        assert!(e.owner_verified);
        assert!(e.opted_in);
    }

    #[test]
    fn a_withdrawn_participant_is_no_longer_marked_as_opted_in() {
        let s = store();
        let conn = s.connection();
        let id =
            upsert_account(conn, "github", "1", "ex", None, Provenance::OwnerSubmitted).unwrap();
        conn.execute(
            "INSERT INTO research_participants
                 (canonical_id, joined_at, withdrawn_at, consent_aggregate, consent_public_profile)
             VALUES (?1, ?2, ?2, 1, 1)",
            params![id, Utc::now().to_rfc3339()],
        )
        .unwrap();

        let e = &directory(conn, 50, 0).unwrap()[0];
        assert!(
            !e.opted_in,
            "withdrawal must take effect on the directory listing"
        );
    }

    #[test]
    fn directory_figures_come_from_recorded_eligibility() {
        let s = store();
        let conn = s.connection();
        let id = upsert_account(
            conn,
            "github",
            "1",
            "ducks",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        let b = Period::calendar_year(2025);
        let c = Period::calendar_year(2026);

        put_eligibility(
            conn,
            id,
            "commits_authored",
            b,
            c,
            &Eligibility::Eligible {
                baseline: 1364.0,
                comparison: 8552.0,
            },
        )
        .unwrap();
        put_eligibility(
            conn,
            id,
            "unique_logical_releases",
            b,
            c,
            &Eligibility::Eligible {
                baseline: 18.0,
                comparison: 528.0,
            },
        )
        .unwrap();
        // An ineligible metric must not count toward coverage.
        put_eligibility(
            conn,
            id,
            "ci_success_rate",
            b,
            c,
            &Eligibility::Ineligible(crate::eligibility::IneligibilityReason::Unsupported {
                detail: "not implemented".into(),
            }),
        )
        .unwrap();

        let e = &directory(conn, 50, 0).unwrap()[0];
        assert_eq!(e.metrics_comparable, 2);
        assert_eq!(e.commits_comparison, Some(8552.0));
    }

    #[test]
    fn an_account_without_commit_data_shows_no_commit_figure() {
        let s = store();
        let conn = s.connection();
        let id = upsert_account(
            conn,
            "github",
            "1",
            "quiet",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        put_eligibility(
            conn,
            id,
            "commits_authored",
            Period::calendar_year(2025),
            Period::calendar_year(2026),
            &Eligibility::Ineligible(crate::eligibility::IneligibilityReason::MissingData {
                detail: "github unavailable".into(),
            }),
        )
        .unwrap();

        let e = &directory(conn, 50, 0).unwrap()[0];
        assert_eq!(e.metrics_comparable, 0);
        assert!(
            e.commits_comparison.is_none(),
            "missing data must not render as zero"
        );
    }

    #[test]
    fn the_directory_paginates() {
        let s = store();
        let conn = s.connection();
        for i in 0..5 {
            upsert_account(
                conn,
                "github",
                &i.to_string(),
                &format!("u{i}"),
                None,
                Provenance::VisitorSubmitted,
            )
            .unwrap();
        }
        assert_eq!(directory(conn, 2, 0).unwrap().len(), 2);
        assert_eq!(directory(conn, 2, 4).unwrap().len(), 1);
        assert_eq!(directory_count(conn).unwrap(), 5);
    }

    #[test]
    fn an_empty_dataset_yields_an_empty_directory() {
        let s = store();
        assert!(directory(s.connection(), 50, 0).unwrap().is_empty());
        assert_eq!(directory_count(s.connection()).unwrap(), 0);
    }

    #[test]
    fn populations_are_counted_separately() {
        let s = store();
        let conn = s.connection();
        let id = upsert_account(
            conn,
            "github",
            "1",
            "ducks",
            None,
            Provenance::VisitorSubmitted,
        )
        .unwrap();
        put_eligibility(
            conn,
            id,
            "m",
            Period::calendar_year(2025),
            Period::calendar_year(2026),
            &Eligibility::Eligible {
                baseline: 1.0,
                comparison: 2.0,
            },
        )
        .unwrap();

        let counts = population_counts(conn).unwrap();
        assert_eq!(counts.analyzed, 1);
        assert_eq!(counts.comparable, 1);
        // Being analyzed is not being verified, participating, or
        // disclosing AI usage.
        assert_eq!(counts.owners_verified, 0);
        assert_eq!(counts.participants, 0);
        assert_eq!(counts.ai_usage_known, 0);
    }
}
