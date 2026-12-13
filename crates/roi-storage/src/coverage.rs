//! Persisting what a collection run actually managed to see.

use chrono::Utc;
use roi_core::period::PeriodAlignment;
use roi_core::{Coverage, Period, PeriodPair, SourcePlatform};
use rusqlite::params;

use crate::{Result, Store};

impl Store {
    /// Record coverage for one source over one period.
    ///
    /// Called on success and on failure. A source that errors must leave a
    /// row saying so, otherwise the report cannot tell a failed npm fetch
    /// from a developer with no npm packages.
    pub fn put_coverage(
        &self,
        developer_id: &str,
        platform: SourcePlatform,
        period: Period,
        coverage: &Coverage,
    ) -> Result<()> {
        self.conn().execute(
            "INSERT INTO source_coverage
                 (developer_id, platform, period_start, period_end, state, detail, collected_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(developer_id, platform, period_start, period_end)
             DO UPDATE SET state = excluded.state,
                           detail = excluded.detail,
                           collected_at = excluded.collected_at",
            params![
                developer_id,
                platform.slug(),
                period.start.to_rfc3339(),
                period.end.to_rfc3339(),
                coverage.label(),
                coverage.detail(),
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Coverage for one source and period, if a collection run recorded it.
    ///
    /// `None` means no run has attempted this source and period. That is
    /// itself distinct from a recorded failure, and callers must treat it
    /// as unavailable rather than as zero.
    ///
    /// Matches an exact window first, then any collected window that fully
    /// contains the requested one. Collecting all of 2025 does cover
    /// January to December 9 of 2025, so a report asking for the shorter
    /// window should not be told the data is missing. The narrowest
    /// containing window wins, since it is the most specific evidence.
    pub fn coverage_for(
        &self,
        developer_id: &str,
        platform: SourcePlatform,
        period: Period,
    ) -> Result<Option<Coverage>> {
        let row: Option<(String, Option<String>)> = self
            .conn()
            .query_row(
                "SELECT state, detail FROM source_coverage
                 WHERE developer_id = ?1 AND platform = ?2
                   AND period_start <= ?3 AND period_end >= ?4
                 ORDER BY (julianday(period_end) - julianday(period_start)) ASC
                 LIMIT 1",
                params![
                    developer_id,
                    platform.slug(),
                    period.start.to_rfc3339(),
                    period.end.to_rfc3339()
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();

        Ok(row.map(|(state, detail)| rebuild_coverage(&state, detail)))
    }

    /// Latest aligned pair actually collected for this developer and these years.
    /// Reading a report must not advance its cutoff with the wall clock: that
    /// would ask for coverage that yesterday's collection could not provide.
    /// Use exact stored windows, since slicing apportioned commit totals changes
    /// their meaning. Failed/partial sources remain reportable as such.
    pub fn latest_collected_pair(
        &self,
        developer_id: &str,
        baseline_year: i32,
        comparison_year: i32,
    ) -> Result<Option<PeriodPair>> {
        let mut stmt = self.conn().prepare(
            "SELECT period_start, period_end FROM source_coverage
             WHERE developer_id = ?1 AND platform = 'github'
             ORDER BY period_end DESC",
        )?;
        let periods = stmt
            .query_map([developer_id], |row| {
                Ok(Period::new(row.get(0)?, row.get(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        use chrono::Datelike;
        for comparison in periods.iter().filter(|p| {
            p.start.year() == comparison_year
                && p.start == Period::calendar_year(comparison_year).start
        }) {
            for baseline in periods.iter().filter(|p| {
                p.start.year() == baseline_year
                    && p.start == Period::calendar_year(baseline_year).start
            }) {
                let pair = PeriodPair::new(*baseline, *comparison);
                if pair.alignment() != PeriodAlignment::Mismatched {
                    return Ok(Some(pair));
                }
            }
        }
        Ok(None)
    }

    /// Every coverage row for a period, for the report's source summary.
    pub fn coverage_summary(
        &self,
        developer_id: &str,
        period: Period,
    ) -> Result<Vec<(SourcePlatform, Coverage)>> {
        let mut stmt = self.conn().prepare(
            "SELECT platform, state, detail FROM source_coverage
             WHERE developer_id = ?1 AND period_start = ?2 AND period_end = ?3
             ORDER BY platform",
        )?;
        let rows = stmt.query_map(
            params![
                developer_id,
                period.start.to_rfc3339(),
                period.end.to_rfc3339()
            ],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )?;

        let mut out = Vec::new();
        for row in rows {
            let (platform, state, detail) = row?;
            out.push((
                crate::events::platform_from_slug(&platform),
                rebuild_coverage(&state, detail),
            ));
        }
        Ok(out)
    }
}

fn rebuild_coverage(state: &str, detail: Option<String>) -> Coverage {
    let detail = detail.unwrap_or_default();
    match state {
        "complete" => Coverage::Complete,
        "observed zero" => Coverage::ObservedZero,
        "partial" => Coverage::Partial { note: detail },
        "unsupported" => Coverage::Unsupported { reason: detail },
        "unresolved attribution" => Coverage::UnresolvedAttribution { note: detail },
        // Anything unrecognised is treated as unavailable, never as
        // complete. Failing closed keeps an unknown state from being
        // presented as a trustworthy zero.
        _ => Coverage::Unavailable { reason: detail },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn collected_pair_requires_matching_windows_and_preserves_developer_scope() {
        let store = Store::open_in_memory().unwrap();
        let old = Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0).unwrap();
        let new = Utc.with_ymd_and_hms(2026, 12, 13, 0, 0, 0).unwrap();
        let pair = PeriodPair::year_to_date(2025, 2026, old);
        for p in [pair.baseline, pair.comparison] {
            store
                .put_coverage("d", SourcePlatform::GitHub, p, &Coverage::Complete)
                .unwrap();
        }
        let newer = PeriodPair::year_to_date(2025, 2026, new);
        store
            .put_coverage(
                "d",
                SourcePlatform::GitHub,
                newer.comparison,
                &Coverage::Complete,
            )
            .unwrap();
        store
            .put_coverage(
                "other",
                SourcePlatform::GitHub,
                newer.baseline,
                &Coverage::Complete,
            )
            .unwrap();
        assert_eq!(
            store.latest_collected_pair("d", 2025, 2026).unwrap(),
            Some(pair)
        );
        assert_eq!(
            store.latest_collected_pair("unknown", 2025, 2026).unwrap(),
            None
        );
        assert_eq!(store.latest_collected_pair("d", 2023, 2024).unwrap(), None);
        store
            .put_coverage(
                "d",
                SourcePlatform::GitHub,
                newer.baseline,
                &Coverage::Complete,
            )
            .unwrap();
        assert_eq!(
            store.latest_collected_pair("d", 2025, 2026).unwrap(),
            Some(newer)
        );
    }

    #[test]
    fn coverage_round_trips_with_its_detail() {
        let store = Store::open_in_memory().unwrap();
        store.upsert_developer("github:ducks", None).unwrap();
        let p = Period::calendar_year(2026);

        store
            .put_coverage(
                "github:ducks",
                SourcePlatform::GitHub,
                p,
                &Coverage::Partial {
                    note: "capped at 100 repositories".into(),
                },
            )
            .unwrap();

        let got = store
            .coverage_for("github:ducks", SourcePlatform::GitHub, p)
            .unwrap()
            .unwrap();
        assert_eq!(
            got,
            Coverage::Partial {
                note: "capped at 100 repositories".into()
            }
        );
    }

    #[test]
    fn observed_zero_and_unavailable_stay_distinct_in_storage() {
        let store = Store::open_in_memory().unwrap();
        store.upsert_developer("d", None).unwrap();
        let p = Period::calendar_year(2026);

        store
            .put_coverage("d", SourcePlatform::Npm, p, &Coverage::ObservedZero)
            .unwrap();
        store
            .put_coverage(
                "d",
                SourcePlatform::PyPI,
                p,
                &Coverage::Unavailable {
                    reason: "503 from registry".into(),
                },
            )
            .unwrap();

        let npm = store
            .coverage_for("d", SourcePlatform::Npm, p)
            .unwrap()
            .unwrap();
        let pypi = store
            .coverage_for("d", SourcePlatform::PyPI, p)
            .unwrap()
            .unwrap();

        assert!(npm.is_comparable());
        assert!(!pypi.is_comparable());
    }

    #[test]
    fn a_wider_collected_window_covers_a_narrower_query() {
        // Collection stores the full 2025 calendar year. A year-to-date
        // report asking for Jan 1 to Dec 9 2025 is inside that window, so
        // the data is present and must not read as missing.
        let store = Store::open_in_memory().unwrap();
        store.upsert_developer("d", None).unwrap();
        store
            .put_coverage(
                "d",
                SourcePlatform::GitHub,
                Period::calendar_year(2025),
                &Coverage::Complete,
            )
            .unwrap();

        let ytd = Period::year_to_date(
            2025,
            chrono::Utc.with_ymd_and_hms(2025, 12, 9, 0, 0, 0).unwrap(),
        );
        assert_eq!(
            store
                .coverage_for("d", SourcePlatform::GitHub, ytd)
                .unwrap(),
            Some(Coverage::Complete)
        );
    }

    #[test]
    fn a_narrower_collected_window_does_not_cover_a_wider_query() {
        // Collecting only part of 2026 cannot vouch for the whole year.
        let store = Store::open_in_memory().unwrap();
        store.upsert_developer("d", None).unwrap();
        let partial = Period::year_to_date(
            2026,
            chrono::Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap(),
        );
        store
            .put_coverage("d", SourcePlatform::GitHub, partial, &Coverage::Complete)
            .unwrap();

        assert!(
            store
                .coverage_for("d", SourcePlatform::GitHub, Period::calendar_year(2026))
                .unwrap()
                .is_none(),
            "a partial collection must not vouch for the full year"
        );
    }

    #[test]
    fn the_narrowest_containing_window_is_preferred() {
        let store = Store::open_in_memory().unwrap();
        store.upsert_developer("d", None).unwrap();
        let query = Period::year_to_date(
            2026,
            chrono::Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap(),
        );
        // A wide window says complete; a narrow one says partial. The
        // narrow one is the more specific evidence about this query.
        store
            .put_coverage(
                "d",
                SourcePlatform::GitHub,
                Period::calendar_year(2026),
                &Coverage::Complete,
            )
            .unwrap();
        store
            .put_coverage(
                "d",
                SourcePlatform::GitHub,
                query,
                &Coverage::Partial {
                    note: "capped".into(),
                },
            )
            .unwrap();

        assert!(matches!(
            store
                .coverage_for("d", SourcePlatform::GitHub, query)
                .unwrap(),
            Some(Coverage::Partial { .. })
        ));
    }

    #[test]
    fn never_attempted_is_none_not_complete() {
        let store = Store::open_in_memory().unwrap();
        store.upsert_developer("d", None).unwrap();
        let got = store
            .coverage_for("d", SourcePlatform::Hex, Period::calendar_year(2026))
            .unwrap();
        assert!(
            got.is_none(),
            "an unattempted source must not look collected"
        );
    }

    #[test]
    fn unknown_state_fails_closed_to_unavailable() {
        assert!(matches!(
            rebuild_coverage("something-new", None),
            Coverage::Unavailable { .. }
        ));
    }

    #[test]
    fn summary_lists_every_source_for_the_period() {
        let store = Store::open_in_memory().unwrap();
        store.upsert_developer("d", None).unwrap();
        let p = Period::calendar_year(2026);
        for (plat, cov) in [
            (SourcePlatform::GitHub, Coverage::Complete),
            (SourcePlatform::CratesIo, Coverage::Complete),
            (SourcePlatform::Npm, Coverage::ObservedZero),
        ] {
            store.put_coverage("d", plat, p, &cov).unwrap();
        }
        let summary = store.coverage_summary("d", p).unwrap();
        assert_eq!(summary.len(), 3);
    }

    #[test]
    fn recording_coverage_twice_updates_rather_than_duplicates() {
        let store = Store::open_in_memory().unwrap();
        store.upsert_developer("d", None).unwrap();
        let p = Period::calendar_year(2026);
        store
            .put_coverage(
                "d",
                SourcePlatform::GitHub,
                p,
                &Coverage::Unavailable {
                    reason: "timeout".into(),
                },
            )
            .unwrap();
        store
            .put_coverage("d", SourcePlatform::GitHub, p, &Coverage::Complete)
            .unwrap();

        let n: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM source_coverage", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        // A retry that succeeds must replace the earlier failure.
        assert_eq!(
            store
                .coverage_for("d", SourcePlatform::GitHub, p)
                .unwrap()
                .unwrap(),
            Coverage::Complete
        );
    }
}
