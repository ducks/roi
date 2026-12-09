//! Reporting periods and equivalent-period comparison.
//!
//! Nothing in here knows about 2025 or 2026. A period is any half-open
//! UTC interval, and the comparison logic is driven by the periods it is
//! given.

use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};
use serde::{Deserialize, Serialize};

/// A half-open reporting interval `[start, end)`.
///
/// Half-open removes the double-counting an inclusive end date causes at a
/// year boundary: an event at exactly 2026-01-01T00:00:00Z belongs to 2026
/// and to no other period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Period {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// How a period's extent was decided, which determines whether a
/// comparison between two periods is like-for-like.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeriodAlignment {
    /// Both periods cover the same calendar extent.
    FullCalendar,
    /// Both periods were truncated to the same elapsed portion, so an
    /// incomplete current year compares against the matching slice of the
    /// baseline year.
    YearToDate,
    /// Extents differ. Any comparison must be labelled.
    Mismatched,
}

impl Period {
    pub fn new(start: DateTime<Utc>, end: DateTime<Utc>) -> Self {
        Self { start, end }
    }

    /// A full calendar year in UTC.
    pub fn calendar_year(year: i32) -> Self {
        Self {
            start: Utc.with_ymd_and_hms(year, 1, 1, 0, 0, 0).unwrap(),
            end: Utc.with_ymd_and_hms(year + 1, 1, 1, 0, 0, 0).unwrap(),
        }
    }

    /// A calendar year truncated to the same month and day as `as_of`.
    ///
    /// This is how an incomplete year is compared fairly. Using day-of-year
    /// arithmetic instead would misalign across a leap year: day 100 of
    /// 2024 is a different calendar date than day 100 of 2025. Anchoring on
    /// month and day keeps "Jan 1 to Dec 9" meaning the same dates in every
    /// year.
    ///
    /// Feb 29 as an anchor does not exist in a non-leap year, so it falls
    /// back to Mar 1, preserving the elapsed-days intent.
    pub fn year_to_date(year: i32, as_of: DateTime<Utc>) -> Self {
        let start = Utc.with_ymd_and_hms(year, 1, 1, 0, 0, 0).unwrap();
        let end = match Utc
            .with_ymd_and_hms(year, as_of.month(), as_of.day(), 0, 0, 0)
            .single()
        {
            Some(d) => d,
            None => Utc.with_ymd_and_hms(year, 3, 1, 0, 0, 0).unwrap(),
        };
        Self { start, end }
    }

    /// Whether an instant falls inside this period.
    pub fn contains(&self, at: DateTime<Utc>) -> bool {
        at >= self.start && at < self.end
    }

    pub fn duration(&self) -> Duration {
        self.end - self.start
    }

    /// Length in whole days, used to normalise a count into a daily rate.
    pub fn days(&self) -> i64 {
        self.duration().num_days()
    }

    /// Whether this period is still running as of `now`.
    pub fn is_incomplete(&self, now: DateTime<Utc>) -> bool {
        self.end > now
    }

    pub fn label(&self) -> String {
        if *self == Period::calendar_year(self.start.year()) {
            return self.start.year().to_string();
        }
        format!(
            "{} to {}",
            self.start.format("%Y-%m-%d"),
            self.end.format("%Y-%m-%d")
        )
    }
}

/// A baseline period and a comparison period, plus how comparable they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodPair {
    pub baseline: Period,
    pub comparison: Period,
}

impl PeriodPair {
    pub fn new(baseline: Period, comparison: Period) -> Self {
        Self {
            baseline,
            comparison,
        }
    }

    /// Two calendar years compared in full.
    pub fn calendar_years(baseline: i32, comparison: i32) -> Self {
        Self::new(
            Period::calendar_year(baseline),
            Period::calendar_year(comparison),
        )
    }

    /// Two years compared over the same elapsed portion. This is the
    /// default when the comparison year is still running.
    pub fn year_to_date(baseline: i32, comparison: i32, as_of: DateTime<Utc>) -> Self {
        Self::new(
            Period::year_to_date(baseline, as_of),
            Period::year_to_date(comparison, as_of),
        )
    }

    /// Classify how like-for-like the two periods are.
    ///
    /// A one-day tolerance absorbs the leap-day difference between two
    /// year-to-date windows, which is a rounding artefact rather than a
    /// methodological mismatch.
    pub fn alignment(&self) -> PeriodAlignment {
        let b = self.baseline;
        let c = self.comparison;

        let both_full = b == Period::calendar_year(b.start.year())
            && c == Period::calendar_year(c.start.year());
        if both_full {
            return PeriodAlignment::FullCalendar;
        }

        let same_anchor = b.start.month() == c.start.month()
            && b.start.day() == c.start.day()
            && b.end.month() == c.end.month()
            && b.end.day() == c.end.day();
        let close_enough = (b.days() - c.days()).abs() <= 1;

        if same_anchor && close_enough {
            PeriodAlignment::YearToDate
        } else {
            PeriodAlignment::Mismatched
        }
    }

    /// Human-readable warning when the two periods are not like-for-like.
    pub fn mismatch_warning(&self) -> Option<String> {
        match self.alignment() {
            PeriodAlignment::Mismatched => Some(format!(
                "Periods cover different extents ({} days vs {} days). \
                 Differences partly reflect the unequal windows.",
                self.baseline.days(),
                self.comparison.days()
            )),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap()
    }

    #[test]
    fn calendar_year_is_half_open_so_boundaries_never_double_count() {
        let y2025 = Period::calendar_year(2025);
        let y2026 = Period::calendar_year(2026);
        let boundary = at(2026, 1, 1);
        assert!(!y2025.contains(boundary));
        assert!(y2026.contains(boundary));
        assert!(y2025.contains(at(2025, 12, 31)));
    }

    #[test]
    fn leap_year_length_is_respected() {
        assert_eq!(Period::calendar_year(2024).days(), 366);
        assert_eq!(Period::calendar_year(2025).days(), 365);
    }

    #[test]
    fn year_to_date_anchors_on_calendar_date_not_day_number() {
        let as_of = at(2026, 12, 9);
        let p2025 = Period::year_to_date(2025, as_of);
        let p2026 = Period::year_to_date(2026, as_of);
        assert_eq!(p2025.end, at(2025, 12, 9));
        assert_eq!(p2026.end, at(2026, 12, 9));
        // Same calendar window in both years.
        assert_eq!(p2025.days(), p2026.days());
    }

    #[test]
    fn year_to_date_across_a_leap_year_stays_within_one_day() {
        let as_of = at(2026, 12, 9);
        let pair = PeriodPair::year_to_date(2024, 2026, as_of);
        // 2024 is a leap year, so its YTD window is one day longer.
        assert_eq!(pair.baseline.days() - pair.comparison.days(), 1);
        assert_eq!(pair.alignment(), PeriodAlignment::YearToDate);
    }

    #[test]
    fn feb_29_anchor_falls_back_in_a_non_leap_year() {
        let as_of = at(2024, 2, 29);
        let p = Period::year_to_date(2025, as_of);
        assert_eq!(p.end, at(2025, 3, 1));
    }

    #[test]
    fn full_year_against_partial_year_is_flagged_as_mismatched() {
        let pair = PeriodPair::new(
            Period::calendar_year(2025),
            Period::year_to_date(2026, at(2026, 12, 9)),
        );
        assert_eq!(pair.alignment(), PeriodAlignment::Mismatched);
        assert!(pair.mismatch_warning().is_some());
    }

    #[test]
    fn matching_full_years_need_no_warning() {
        let pair = PeriodPair::calendar_years(2025, 2026);
        assert_eq!(pair.alignment(), PeriodAlignment::FullCalendar);
        assert!(pair.mismatch_warning().is_none());
    }

    #[test]
    fn incomplete_period_is_detected() {
        let now = at(2026, 12, 9);
        assert!(Period::calendar_year(2026).is_incomplete(now));
        assert!(!Period::calendar_year(2025).is_incomplete(now));
    }
}
