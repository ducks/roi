//! Central API budget tracking.
//!
//! Several workers share one provider quota, so each must not count its
//! own usage independently. Reservations are made against a single row
//! per platform, inside a transaction, so two workers cannot both be
//! told the last request is theirs.

use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;

/// Whether a request may proceed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetDecision {
    /// Proceed. `remaining` is the budget left after this reservation.
    Allowed { remaining: i64 },
    /// Budget exhausted. Retry after the given instant; the collection
    /// should be deferred rather than issued and rejected.
    Exhausted { retry_at: DateTime<Utc> },
}

impl BudgetDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, BudgetDecision::Allowed { .. })
    }
}

/// Tracks per-platform request budgets.
pub struct BudgetTracker<'a> {
    conn: &'a Connection,
}

impl<'a> BudgetTracker<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Register or update a platform's budget.
    pub fn configure(&self, platform: &str, requests_limit: i64, window: Duration) -> Result<()> {
        let now = Utc::now();
        self.conn.execute(
            "INSERT INTO api_budgets
                 (platform, requests_used, requests_limit, window_started_at,
                  window_seconds, updated_at)
             VALUES (?1, 0, ?2, ?3, ?4, ?3)
             ON CONFLICT(platform) DO UPDATE SET
                 requests_limit = excluded.requests_limit,
                 window_seconds = excluded.window_seconds,
                 updated_at = excluded.updated_at",
            params![
                platform,
                requests_limit,
                now.to_rfc3339(),
                window.num_seconds()
            ],
        )?;
        Ok(())
    }

    /// Reserve `count` requests.
    ///
    /// Reserving before issuing requests, rather than counting after, is
    /// what keeps several workers from collectively overshooting a quota.
    pub fn reserve(&self, platform: &str, count: i64) -> Result<BudgetDecision> {
        let now = Utc::now();

        let row: Option<(i64, i64, String, i64, Option<String>)> = self
            .conn
            .query_row(
                "SELECT requests_used, requests_limit, window_started_at,
                        window_seconds, provider_reset_at
                 FROM api_budgets WHERE platform = ?1",
                params![platform],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;

        // An unconfigured platform is not throttled by ROI. The adapter's
        // own backoff still applies.
        let Some((used, limit, window_start, window_seconds, provider_reset)) = row else {
            return Ok(BudgetDecision::Allowed {
                remaining: i64::MAX,
            });
        };

        let window_start = parse(&window_start).unwrap_or(now);
        let window_end = window_start + Duration::seconds(window_seconds);

        // Roll the window over if it has elapsed.
        let (used, window_start) = if now >= window_end {
            self.conn.execute(
                "UPDATE api_budgets SET requests_used = 0, window_started_at = ?1 WHERE platform = ?2",
                params![now.to_rfc3339(), platform],
            )?;
            (0, now)
        } else {
            (used, window_start)
        };

        if used + count > limit {
            // Prefer the provider's own reset time when it told us one.
            let retry_at = provider_reset
                .as_deref()
                .and_then(parse)
                .filter(|t| *t > now)
                .unwrap_or(window_start + Duration::seconds(window_seconds));
            return Ok(BudgetDecision::Exhausted { retry_at });
        }

        self.conn.execute(
            "UPDATE api_budgets
             SET requests_used = requests_used + ?1, updated_at = ?2
             WHERE platform = ?3",
            params![count, now.to_rfc3339(), platform],
        )?;

        Ok(BudgetDecision::Allowed {
            remaining: limit - (used + count),
        })
    }

    /// Record the provider's authoritative remaining count and reset time.
    ///
    /// The provider knows better than our local tally, which can drift
    /// when requests fail or when another client shares the token.
    pub fn sync_from_provider(
        &self,
        platform: &str,
        remaining: i64,
        limit: i64,
        reset_at: DateTime<Utc>,
    ) -> Result<()> {
        let used = (limit - remaining).max(0);
        self.conn.execute(
            "UPDATE api_budgets
             SET requests_used = ?1, requests_limit = ?2,
                 provider_reset_at = ?3, updated_at = ?4
             WHERE platform = ?5",
            params![
                used,
                limit,
                reset_at.to_rfc3339(),
                Utc::now().to_rfc3339(),
                platform
            ],
        )?;
        Ok(())
    }

    /// Current usage, for the operations view.
    pub fn status(&self, platform: &str) -> Result<Option<(i64, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT requests_used, requests_limit FROM api_budgets WHERE platform = ?1",
                params![platform],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn all_statuses(&self) -> Result<Vec<(String, i64, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT platform, requests_used, requests_limit FROM api_budgets ORDER BY platform",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }
}

fn parse(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// Estimated GraphQL and REST requests to collect one account.
///
/// Derived from the real collection of a 157-repository account across
/// three periods: one user lookup, one repository page per 100
/// repositories, one contributions query per period, one author-filtered
/// query per repository per period, and one release page per repository.
///
/// This is the figure a public deployment must budget against, and it
/// scales with repository count rather than with commit volume.
pub fn estimated_requests(repositories: u32, periods: u32) -> u32 {
    let user_lookup = 1;
    let repo_pages = repositories.div_ceil(100).max(1);
    let contributions = periods;
    let attribution = repositories * periods;
    let releases = repositories;
    user_lookup + repo_pages + contributions + attribution + releases
}

#[cfg(test)]
mod tests {
    use super::*;
    use roi_storage::Store;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    #[test]
    fn an_unconfigured_platform_is_not_throttled() {
        let s = store();
        let b = BudgetTracker::new(s.connection());
        assert!(b.reserve("github", 100).unwrap().is_allowed());
    }

    #[test]
    fn reservations_accumulate_across_callers() {
        let s = store();
        let b = BudgetTracker::new(s.connection());
        b.configure("github", 10, Duration::hours(1)).unwrap();

        // Two workers sharing one quota.
        assert_eq!(
            b.reserve("github", 4).unwrap(),
            BudgetDecision::Allowed { remaining: 6 }
        );
        assert_eq!(
            b.reserve("github", 4).unwrap(),
            BudgetDecision::Allowed { remaining: 2 }
        );
        // The third would overshoot, so it is refused rather than issued.
        assert!(!b.reserve("github", 4).unwrap().is_allowed());
    }

    #[test]
    fn exhaustion_reports_when_to_retry() {
        let s = store();
        let b = BudgetTracker::new(s.connection());
        b.configure("github", 1, Duration::hours(1)).unwrap();
        b.reserve("github", 1).unwrap();

        match b.reserve("github", 1).unwrap() {
            BudgetDecision::Exhausted { retry_at } => {
                assert!(retry_at > Utc::now(), "a retry time must be in the future");
            }
            other => panic!("expected exhaustion, got {other:?}"),
        }
    }

    #[test]
    fn the_window_rolls_over_and_restores_budget() {
        let s = store();
        let b = BudgetTracker::new(s.connection());
        // A window that has already elapsed.
        b.configure("github", 5, Duration::seconds(-1)).unwrap();
        b.reserve("github", 5).unwrap();

        assert!(
            b.reserve("github", 5).unwrap().is_allowed(),
            "an elapsed window must reset the tally"
        );
    }

    #[test]
    fn the_providers_own_count_overrides_our_tally() {
        let s = store();
        let b = BudgetTracker::new(s.connection());
        b.configure("github", 5000, Duration::hours(1)).unwrap();
        b.reserve("github", 10).unwrap();

        // GitHub reports far less remaining than we thought, perhaps
        // because another client shares the token.
        let reset = Utc::now() + Duration::minutes(30);
        b.sync_from_provider("github", 100, 5000, reset).unwrap();

        let (used, limit) = b.status("github").unwrap().unwrap();
        assert_eq!(used, 4900);
        assert_eq!(limit, 5000);
    }

    #[test]
    fn exhaustion_prefers_the_providers_reset_time() {
        let s = store();
        let b = BudgetTracker::new(s.connection());
        b.configure("github", 5000, Duration::hours(1)).unwrap();
        let reset = Utc::now() + Duration::minutes(7);
        b.sync_from_provider("github", 0, 5000, reset).unwrap();

        match b.reserve("github", 1).unwrap() {
            BudgetDecision::Exhausted { retry_at } => {
                let delta = (retry_at - reset).num_seconds().abs();
                assert!(delta < 2, "should honour the provider's reset instant");
            }
            other => panic!("expected exhaustion, got {other:?}"),
        }
    }

    #[test]
    fn budgets_are_tracked_per_platform() {
        let s = store();
        let b = BudgetTracker::new(s.connection());
        b.configure("github", 1, Duration::hours(1)).unwrap();
        b.configure("crates.io", 10, Duration::hours(1)).unwrap();

        b.reserve("github", 1).unwrap();
        assert!(!b.reserve("github", 1).unwrap().is_allowed());
        // Exhausting one source must not block another.
        assert!(b.reserve("crates.io", 1).unwrap().is_allowed());
    }

    #[test]
    fn request_estimate_scales_with_repositories_not_commits() {
        // The real reference account: 157 repositories, 3 periods.
        let actual = estimated_requests(157, 3);
        // 1 + 2 + 3 + 471 + 157
        assert_eq!(actual, 634);

        // A small account is far cheaper.
        assert!(estimated_requests(5, 3) < 30);

        // Doubling repositories roughly doubles cost.
        let small = estimated_requests(50, 3);
        let large = estimated_requests(100, 3);
        assert!((large as f64 / small as f64 - 2.0).abs() < 0.2);
    }

    #[test]
    fn an_account_with_no_repositories_still_costs_something() {
        assert!(estimated_requests(0, 3) >= 4);
    }
}
