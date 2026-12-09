//! Comparing one period against another without overclaiming.

use roi_core::{Coverage, Period};
use serde::{Deserialize, Serialize};

/// A metric value for a single period, with the coverage that produced it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricValue {
    /// The measurement, or `None` when there is nothing to measure.
    ///
    /// `Option` rather than a sentinel such as NaN, because NaN does not
    /// survive a JSON round trip: it serializes to `null` and fails to
    /// deserialize back into an `f64`. Report snapshots must round-trip
    /// exactly, so absence is modelled rather than encoded.
    pub value: Option<f64>,
    pub coverage: Coverage,
    pub period: Period,
}

impl MetricValue {
    pub fn complete(value: f64, period: Period) -> Self {
        Self {
            value: Some(value),
            coverage: Coverage::Complete,
            period,
        }
    }

    /// A genuine measurement of no activity.
    pub fn observed_zero(period: Period) -> Self {
        Self {
            value: Some(0.0),
            coverage: Coverage::ObservedZero,
            period,
        }
    }

    /// A metric that could not be collected. The value is not zero; it is
    /// absent, and callers must check coverage before using it.
    pub fn unavailable(period: Period, reason: impl Into<String>) -> Self {
        Self {
            value: None,
            coverage: Coverage::Unavailable {
                reason: reason.into(),
            },
            period,
        }
    }

    pub fn unsupported(period: Period, reason: impl Into<String>) -> Self {
        Self {
            value: None,
            coverage: Coverage::Unsupported {
                reason: reason.into(),
            },
            period,
        }
    }

    /// Count normalised to a per-day rate, which is how a full year and a
    /// partial year can be compared without misleading the reader.
    pub fn per_day(&self) -> Option<f64> {
        let days = self.period.days();
        let value = self.value?;
        if days <= 0 || !self.coverage.is_comparable() {
            return None;
        }
        Some(value / days as f64)
    }
}

/// The ratio between two period values, or the reason there isn't one.
///
/// Growth from zero is the case that breaks naive reporting: 0 to 12 is not
/// a 1200% improvement and not an infinite multiplier. It is new activity,
/// and this type says so by construction rather than by convention.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ratio {
    /// A real multiplier, both periods non-zero.
    Defined { multiplier: f64 },
    /// Baseline was zero and comparison was not. No multiplier exists.
    FromZero { absolute: f64 },
    /// Both periods were zero. No change, no ratio.
    BothZero,
    /// At least one period lacks comparable data.
    Incomparable,
}

impl Ratio {
    /// Text safe to put in a report. Never renders an infinity or a
    /// percentage of zero.
    pub fn display(&self) -> String {
        match self {
            Ratio::Defined { multiplier } => format!("{multiplier:.1}x"),
            Ratio::FromZero { absolute } => format!("new (+{absolute:.0})"),
            Ratio::BothZero => "no activity".to_string(),
            Ratio::Incomparable => "n/a".to_string(),
        }
    }

    pub fn multiplier(&self) -> Option<f64> {
        match self {
            Ratio::Defined { multiplier } => Some(*multiplier),
            _ => None,
        }
    }
}

/// Whether an increase in a metric is good, bad or neither.
///
/// Exists so the report never colours every rise green. More reverted
/// commits or more reopened issues is not an improvement, and growth in a
/// count like "languages used" is not inherently either.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// More is plausibly better, though still not proof of productivity.
    HigherIsMore,
    /// More is plausibly worse, such as reverts or reopened issues.
    HigherIsWorse,
    /// Direction carries no evaluative meaning.
    Neutral,
}

/// A metric compared across two periods.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    pub metric_id: String,
    pub baseline: MetricValue,
    pub comparison: MetricValue,
    pub direction: Direction,
}

impl Comparison {
    pub fn new(
        metric_id: impl Into<String>,
        baseline: MetricValue,
        comparison: MetricValue,
        direction: Direction,
    ) -> Self {
        Self {
            metric_id: metric_id.into(),
            baseline,
            comparison,
            direction,
        }
    }

    /// Whether arithmetic on these two values is meaningful.
    pub fn is_comparable(&self) -> bool {
        self.baseline.coverage.is_comparable()
            && self.comparison.coverage.is_comparable()
            && self.baseline.value.is_some()
            && self.comparison.value.is_some()
    }

    /// Difference in absolute terms.
    pub fn absolute_change(&self) -> Option<f64> {
        if !self.is_comparable() {
            return None;
        }
        Some(self.comparison.value? - self.baseline.value?)
    }

    /// Ratio between periods, classified so a zero baseline cannot become
    /// an infinite multiplier.
    pub fn ratio(&self) -> Ratio {
        if !self.is_comparable() {
            return Ratio::Incomparable;
        }
        let (Some(b), Some(c)) = (self.baseline.value, self.comparison.value) else {
            return Ratio::Incomparable;
        };

        if b == 0.0 && c == 0.0 {
            return Ratio::BothZero;
        }
        if b == 0.0 {
            return Ratio::FromZero { absolute: c };
        }
        Ratio::Defined { multiplier: c / b }
    }

    /// Percentage change, only where a baseline exists to be a percentage of.
    pub fn percent_change(&self) -> Option<f64> {
        match self.ratio() {
            Ratio::Defined { multiplier } => Some((multiplier - 1.0) * 100.0),
            _ => None,
        }
    }

    /// Ratio of per-day rates, which is the fair comparison when the two
    /// periods are of different lengths.
    pub fn normalized_ratio(&self) -> Ratio {
        if !self.is_comparable() {
            return Ratio::Incomparable;
        }
        let (Some(b), Some(c)) = (self.baseline.per_day(), self.comparison.per_day()) else {
            return Ratio::Incomparable;
        };
        if b == 0.0 && c == 0.0 {
            return Ratio::BothZero;
        }
        if b == 0.0 {
            return Ratio::FromZero {
                absolute: self.comparison.value.unwrap_or(0.0),
            };
        }
        Ratio::Defined { multiplier: c / b }
    }

    /// Combined coverage, no better than the weaker of the two periods.
    pub fn coverage(&self) -> Coverage {
        Coverage::merge([
            self.baseline.coverage.clone(),
            self.comparison.coverage.clone(),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn y(year: i32) -> Period {
        Period::calendar_year(year)
    }

    fn cmp_counts(b: f64, c: f64) -> Comparison {
        Comparison::new(
            "test",
            MetricValue::complete(b, y(2025)),
            MetricValue::complete(c, y(2026)),
            Direction::HigherIsMore,
        )
    }

    #[test]
    fn ordinary_growth_yields_a_multiplier() {
        let c = cmp_counts(842.0, 2104.0);
        assert_eq!(c.absolute_change(), Some(1262.0));
        let m = c.ratio().multiplier().unwrap();
        assert!((m - 2.4988).abs() < 0.001);
        assert_eq!(c.ratio().display(), "2.5x");
    }

    #[test]
    fn growth_from_zero_is_not_an_infinite_multiplier() {
        let c = Comparison::new(
            "packages",
            MetricValue::observed_zero(y(2025)),
            MetricValue::complete(12.0, y(2026)),
            Direction::HigherIsMore,
        );
        assert_eq!(c.absolute_change(), Some(12.0));
        assert_eq!(c.ratio(), Ratio::FromZero { absolute: 12.0 });
        assert_eq!(c.ratio().display(), "new (+12)");
        assert!(c.ratio().multiplier().is_none());
        assert!(c.percent_change().is_none());
    }

    #[test]
    fn both_zero_is_no_activity_not_zero_percent_growth() {
        let c = Comparison::new(
            "npm_publishes",
            MetricValue::observed_zero(y(2025)),
            MetricValue::observed_zero(y(2026)),
            Direction::HigherIsMore,
        );
        assert_eq!(c.ratio(), Ratio::BothZero);
        assert_eq!(c.absolute_change(), Some(0.0));
        assert!(c.percent_change().is_none());
    }

    #[test]
    fn missing_data_never_produces_a_number() {
        let c = Comparison::new(
            "downloads",
            MetricValue::unavailable(y(2025), "no historical API"),
            MetricValue::complete(500.0, y(2026)),
            Direction::Neutral,
        );
        assert!(!c.is_comparable());
        assert_eq!(c.absolute_change(), None);
        assert_eq!(c.ratio(), Ratio::Incomparable);
        assert_eq!(c.ratio().display(), "n/a");
    }

    #[test]
    fn missing_data_is_distinct_from_observed_zero() {
        let unavailable = Comparison::new(
            "m",
            MetricValue::unavailable(y(2025), "503"),
            MetricValue::complete(5.0, y(2026)),
            Direction::HigherIsMore,
        );
        let zero = Comparison::new(
            "m",
            MetricValue::observed_zero(y(2025)),
            MetricValue::complete(5.0, y(2026)),
            Direction::HigherIsMore,
        );
        // Same baseline number on screen would be 0 for both; the coverage
        // state is what keeps them apart.
        assert_eq!(unavailable.ratio(), Ratio::Incomparable);
        assert_eq!(zero.ratio(), Ratio::FromZero { absolute: 5.0 });
    }

    #[test]
    fn decline_is_reported_as_a_fraction_not_hidden() {
        let c = cmp_counts(100.0, 40.0);
        assert_eq!(c.absolute_change(), Some(-60.0));
        assert_eq!(c.percent_change(), Some(-60.0));
        assert_eq!(c.ratio().display(), "0.4x");
    }

    #[test]
    fn normalized_ratio_corrects_for_unequal_period_lengths() {
        // Same daily rate, but the comparison period is much shorter.
        let as_of = Utc.with_ymd_and_hms(2026, 7, 2, 0, 0, 0).unwrap();
        let full = Period::calendar_year(2025);
        let half = Period::year_to_date(2026, as_of);

        let c = Comparison::new(
            "commits",
            MetricValue::complete(365.0, full),
            MetricValue::complete(half.days() as f64, half),
            Direction::HigherIsMore,
        );
        // Raw totals suggest a decline.
        assert!(c.ratio().multiplier().unwrap() < 1.0);
        // Per-day rates are equal, so the normalized view shows no change.
        let m = c.normalized_ratio().multiplier().unwrap();
        assert!((m - 1.0).abs() < 0.01);
    }

    #[test]
    fn an_absent_value_survives_a_json_round_trip() {
        // A NaN sentinel serializes to JSON null and then fails to parse
        // back as f64, which would silently break report snapshots. Absence
        // is modelled as None so the round trip is exact.
        let v = MetricValue::unsupported(y(2026), "no historical API");
        let json = serde_json::to_string(&v).unwrap();
        let back: MetricValue = serde_json::from_str(&json).unwrap();
        assert_eq!(back, v);
        assert!(back.value.is_none());
    }

    #[test]
    fn a_present_value_survives_a_json_round_trip() {
        let v = MetricValue::complete(8545.0, y(2026));
        let back: MetricValue = serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        assert_eq!(back, v);
        assert_eq!(back.value, Some(8545.0));
    }

    #[test]
    fn an_absent_value_is_never_treated_as_a_number() {
        let c = Comparison::new(
            "downloads",
            MetricValue::unsupported(y(2025), "lifetime totals only"),
            MetricValue::unsupported(y(2026), "lifetime totals only"),
            Direction::Neutral,
        );
        assert!(!c.is_comparable());
        assert_eq!(c.absolute_change(), None);
        assert_eq!(c.ratio(), Ratio::Incomparable);
        assert_eq!(c.normalized_ratio(), Ratio::Incomparable);
    }

    #[test]
    fn direction_marks_metrics_where_more_is_worse() {
        let c = Comparison::new(
            "reverted_commits",
            MetricValue::complete(2.0, y(2025)),
            MetricValue::complete(20.0, y(2026)),
            Direction::HigherIsWorse,
        );
        assert_eq!(c.direction, Direction::HigherIsWorse);
        // The ratio is still computed; interpretation is the caller's job.
        assert_eq!(c.ratio().display(), "10.0x");
    }

    #[test]
    fn comparison_coverage_degrades_to_the_weaker_period() {
        let c = Comparison::new(
            "commits_by_repo",
            MetricValue::complete(10.0, y(2025)),
            MetricValue {
                value: Some(100.0),
                coverage: Coverage::Partial {
                    note: "capped at 100 repos".into(),
                },
                period: y(2026),
            },
            Direction::HigherIsMore,
        );
        assert!(c.coverage().needs_caveat());
        assert!(c.is_comparable());
    }
}
