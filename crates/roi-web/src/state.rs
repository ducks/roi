//! Shared application state.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use roi_storage::Store;
use serde::{Deserialize, Serialize};

/// Externally configured settings. Nothing about a particular account,
/// year or deployment is compiled in.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WebConfig {
    pub bind: String,
    /// Public base URL, used for share links and Open Graph metadata.
    pub base_url: String,
    pub site_name: String,
    pub tagline: String,
    /// Default comparison periods.
    pub default_baseline: i32,
    pub default_comparison: i32,
    /// How long a report stays fresh before a refresh is offered.
    pub report_freshness_hours: i64,
    /// Minimum interval between refreshes of one account.
    pub refresh_cooldown_hours: i64,
    /// Requests per client per window, for the public submit endpoint.
    pub rate_limit_requests: i64,
    pub rate_limit_window_seconds: i64,
    /// Maximum simultaneous live jobs across the whole service.
    pub max_queue_depth: i64,
    pub contact_email: String,
    /// Minimum non-bot commits for a pre-existing project to count as
    /// actively maintained. Mirrors the CLI so both produce identical
    /// reports.
    pub maintenance_commit_threshold: u32,
    /// Minimum share of repository bytes for a language to count as
    /// used, so a generated config file is not read as adopting one.
    /// Mirrors the CLI so both produce identical reports.
    pub language_byte_threshold: f64,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:3000".into(),
            base_url: "http://127.0.0.1:3000".into(),
            site_name: "ROI".into(),
            tagline: "Did AI make us 10x developers?".into(),
            default_baseline: 2025,
            default_comparison: 2026,
            report_freshness_hours: 24 * 7,
            refresh_cooldown_hours: 6,
            rate_limit_requests: 10,
            rate_limit_window_seconds: 600,
            max_queue_depth: 50,
            contact_email: "".into(),
            maintenance_commit_threshold: 3,
            language_byte_threshold: 0.05,
        }
    }
}

impl WebConfig {
    pub fn freshness(&self) -> Duration {
        Duration::hours(self.report_freshness_hours)
    }

    pub fn cooldown(&self) -> Duration {
        Duration::hours(self.refresh_cooldown_hours)
    }

    /// Whether a report generated at `at` is still fresh enough to serve
    /// without recollecting.
    pub fn is_fresh(&self, at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        now - at < self.freshness()
    }

    /// Whether an account may be refreshed again yet.
    pub fn may_refresh(&self, last: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        now - last >= self.cooldown()
    }

    /// The comparison pair for a report.
    ///
    /// Year-to-date alignment is applied automatically when the
    /// comparison year is still running, because comparing a partial year
    /// against a full one would misstate every figure.
    pub fn period_pair(&self) -> roi_core::PeriodPair {
        use chrono::Datelike;
        let now = Utc::now();
        if self.default_comparison >= now.year() {
            roi_core::PeriodPair::year_to_date(self.default_baseline, self.default_comparison, now)
        } else {
            roi_core::PeriodPair::calendar_years(self.default_baseline, self.default_comparison)
        }
    }

    /// Periods to collect.
    ///
    /// These must be exactly the windows the report asks about. Commit
    /// counts are apportioned across a period's active days from a
    /// single period total, so summing part of an apportioned series is
    /// not the same as asking GitHub about that shorter window. For one
    /// account a full-year 2025 collection sliced to December 11
    /// reported 1,364 commits where GitHub says 1,467, a 7% error on
    /// the baseline.
    ///
    /// Collecting the report's own windows removes the slicing
    /// entirely, so each period's total is exact by construction.
    pub fn collection_periods(&self) -> Vec<roi_core::Period> {
        use chrono::Datelike;
        let now = Utc::now();
        let pair = self.period_pair();

        // The two periods the report compares, plus the year before the
        // baseline on the same alignment, so a historical control is
        // available without introducing a differently-shaped window.
        let historical = if pair.baseline.end.year() > pair.baseline.start.year()
            || pair.baseline == roi_core::Period::calendar_year(pair.baseline.start.year())
        {
            roi_core::Period::calendar_year(self.default_baseline - 1)
        } else {
            roi_core::Period::year_to_date(self.default_baseline - 1, now)
        };

        vec![historical, pair.baseline, pair.comparison]
    }
}

pub struct AppState {
    pub config: WebConfig,
    /// Database path, so a worker can open its own handle rather than
    /// holding the server's connection for a whole collection.
    pub db_path: String,
    /// A single connection behind a mutex. SQLite in WAL mode handles one
    /// writer and many readers, and this service is read-dominated with a
    /// small write rate, so a pool is not yet warranted.
    pub store: Mutex<Store>,
    /// GitHub token, held server-side only and never sent to a browser.
    pub github_token: Option<String>,
}

impl AppState {
    pub fn new(
        config: WebConfig,
        db_path: impl Into<String>,
        store: Store,
        github_token: Option<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            db_path: db_path.into(),
            store: Mutex::new(store),
            github_token,
        })
    }

    /// Collection settings derived from the web configuration, so the
    /// worker and the CLI collect identically.
    pub fn collection_config(&self) -> roi_analysis::Config {
        roi_analysis::Config {
            database: self.db_path.clone(),
            default_baseline: self.config.default_baseline,
            default_comparison: self.config.default_comparison,
            ..Default::default()
        }
    }

    /// Whether collection can run at all.
    pub fn can_collect(&self) -> bool {
        self.github_token.is_some()
    }
}

/// Per-client request quota for the public submit endpoint.
pub mod quota {
    use chrono::{Duration, Utc};
    use rusqlite::{Connection, params};

    /// Record a request and report whether it is within the quota.
    ///
    /// Window start is truncated to the window length, giving fixed
    /// buckets. A fixed window can allow a burst at a boundary, which is
    /// an acceptable trade for a single SQLite row per client per window
    /// rather than a sliding log.
    pub fn check_and_record(
        conn: &Connection,
        client_key: &str,
        limit: i64,
        window: Duration,
    ) -> rusqlite::Result<bool> {
        let secs = window.num_seconds().max(1);
        let bucket = (Utc::now().timestamp() / secs) * secs;
        let bucket_key = bucket.to_string();

        conn.execute(
            "INSERT INTO request_quota (client_key, window_start, requests)
             VALUES (?1, ?2, 1)
             ON CONFLICT(client_key, window_start)
             DO UPDATE SET requests = requests + 1",
            params![client_key, bucket_key],
        )?;

        let used: i64 = conn.query_row(
            "SELECT requests FROM request_quota WHERE client_key = ?1 AND window_start = ?2",
            params![client_key, bucket_key],
            |r| r.get(0),
        )?;

        // Opportunistically drop buckets older than a day so the table
        // does not grow without bound.
        let cutoff = (bucket - 86_400).to_string();
        let _ = conn.execute(
            "DELETE FROM request_quota WHERE window_start < ?1",
            params![cutoff],
        );

        Ok(used <= limit)
    }
}

/// Accounts analyzed, and accounts with comparable history.
///
/// Two separate numbers because they are two separate populations: an
/// analyzed account may lack the history needed to compare periods.
pub fn dataset_counts(store: &Store) -> rusqlite::Result<(i64, i64)> {
    let conn = store.connection();
    let analyzed: i64 = conn
        .query_row("SELECT COUNT(*) FROM canonical_accounts", [], |r| r.get(0))
        .unwrap_or(0);
    let comparable: i64 = conn
        .query_row(
            "SELECT COUNT(DISTINCT canonical_id) FROM research_eligibility WHERE eligible = 1",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Ok((analyzed, comparable))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recent_report_is_fresh_and_an_old_one_is_not() {
        let c = WebConfig::default();
        let now = Utc::now();
        assert!(c.is_fresh(now - Duration::hours(1), now));
        assert!(!c.is_fresh(now - Duration::days(30), now));
    }

    #[test]
    fn the_refresh_cooldown_blocks_repeated_requests() {
        let c = WebConfig::default();
        let now = Utc::now();
        assert!(!c.may_refresh(now - Duration::minutes(5), now));
        assert!(c.may_refresh(now - Duration::days(1), now));
    }

    #[test]
    fn defaults_are_safe_for_a_modest_server() {
        let c = WebConfig::default();
        assert!(
            c.max_queue_depth <= 100,
            "a VPS cannot absorb unbounded work"
        );
        assert!(c.rate_limit_requests <= 100);
        assert!(c.bind.starts_with("127.0.0.1"), "bind locally by default");
    }

    #[test]
    fn the_quota_allows_requests_up_to_the_limit_then_refuses() {
        let store = Store::open_in_memory().unwrap();
        let conn = store.connection();
        let window = Duration::seconds(600);

        for i in 1..=3 {
            assert!(
                quota::check_and_record(conn, "203.0.113.7", 3, window).unwrap(),
                "request {i} should be allowed"
            );
        }
        assert!(
            !quota::check_and_record(conn, "203.0.113.7", 3, window).unwrap(),
            "the fourth request exceeds the limit"
        );
    }

    #[test]
    fn quotas_are_tracked_per_client() {
        let store = Store::open_in_memory().unwrap();
        let conn = store.connection();
        let window = Duration::seconds(600);

        quota::check_and_record(conn, "a", 1, window).unwrap();
        assert!(!quota::check_and_record(conn, "a", 1, window).unwrap());
        // One visitor exhausting their quota must not block another.
        assert!(quota::check_and_record(conn, "b", 1, window).unwrap());
    }

    #[test]
    fn dataset_counts_separate_analyzed_from_comparable() {
        let store = Store::open_in_memory().unwrap();
        let conn = store.connection();
        conn.execute(
            "INSERT INTO canonical_accounts
                 (platform, provider_account_id, current_login, first_analyzed_at)
             VALUES ('github','868959','ducks',?1), ('github','1','other',?1)",
            rusqlite::params![Utc::now().to_rfc3339()],
        )
        .unwrap();
        // Only one of them has comparable history.
        conn.execute(
            "INSERT INTO research_eligibility
                 (canonical_id, metric_id, baseline_start, comparison_start, eligible, evaluated_at)
             VALUES (1,'commits_authored','2025-01-01','2026-01-01',1,?1)",
            rusqlite::params![Utc::now().to_rfc3339()],
        )
        .unwrap();

        let (analyzed, comparable) = dataset_counts(&store).unwrap();
        assert_eq!(analyzed, 2);
        assert_eq!(comparable, 1);
    }

    #[test]
    fn collection_is_disabled_without_a_token() {
        let store = Store::open_in_memory().unwrap();
        let state = AppState::new(WebConfig::default(), ":memory:", store, None);
        assert!(!state.can_collect());

        let store = Store::open_in_memory().unwrap();
        let state = AppState::new(WebConfig::default(), ":memory:", store, Some("t".into()));
        assert!(state.can_collect());
    }
}
