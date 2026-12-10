//! Report assembly.
//!
//! A report is a set of dimension sections, each holding metric rows. There
//! is deliberately no aggregate score: the dimensions are independent and
//! may disagree, and resolving that disagreement is the reader's job.

use chrono::{DateTime, Utc};
use roi_core::period::PeriodAlignment;
use roi_core::{Coverage, METHODOLOGY_VERSION, Period, PeriodPair, SourcePlatform};
use roi_metrics::catalog::{MetricDef, for_dimension};
use roi_metrics::{Comparison, Dimension, MetricValue};
use serde::{Deserialize, Serialize};

/// One metric, compared across the two periods, with its documentation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricRow {
    pub id: String,
    pub title: String,
    pub baseline: MetricValue,
    pub comparison: MetricValue,
    /// Rendered change, for example "2.5x" or "new (+12)".
    pub change: String,
    pub absolute_change: Option<f64>,
    pub percent_change: Option<f64>,
    /// Rate-normalized change, which matters when periods differ in length.
    pub normalized_change: String,
    /// Whether an increase is good, bad or neither.
    pub direction: roi_metrics::Direction,
    pub coverage: Coverage,
    pub definition: String,
    pub provenance: String,
    pub limitations: String,
}

impl MetricRow {
    fn from_comparison(def: &MetricDef, cmp: &Comparison) -> Self {
        Self {
            id: def.id.to_string(),
            title: def.title.to_string(),
            baseline: cmp.baseline.clone(),
            comparison: cmp.comparison.clone(),
            change: cmp.ratio().display(),
            absolute_change: cmp.absolute_change(),
            percent_change: cmp.percent_change(),
            normalized_change: cmp.normalized_ratio().display(),
            direction: def.direction,
            coverage: cmp.coverage(),
            definition: def.definition.to_string(),
            provenance: def.provenance.to_string(),
            limitations: def.limitations.to_string(),
        }
    }

    /// Whether this row carries a usable comparison.
    pub fn is_comparable(&self) -> bool {
        self.baseline.coverage.is_comparable() && self.comparison.coverage.is_comparable()
    }

    /// Whether a value was measured, even if the two periods cannot be
    /// compared.
    ///
    /// Lifetime download totals are the case this exists for. The number
    /// is real and worth showing, but it describes the moment of
    /// collection rather than either period, so comparing the two would
    /// be meaningless. Without this distinction such a metric vanishes
    /// from its section and the reader is told nothing was collected,
    /// which is false.
    pub fn has_standalone_value(&self) -> bool {
        !self.is_comparable() && (self.baseline.value.is_some() || self.comparison.value.is_some())
    }

    /// A measured value that stands on its own, with no comparison.
    pub fn standalone_value(&self) -> Option<f64> {
        self.comparison.value.or(self.baseline.value)
    }
}

/// One dimension's section of the report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DimensionSection {
    pub slug: String,
    pub title: String,
    /// What this dimension can and cannot show, rendered with the numbers.
    pub caveat: String,
    pub metrics: Vec<MetricRow>,
}

impl DimensionSection {
    /// Metrics in this section that produced a usable comparison.
    pub fn comparable_metrics(&self) -> impl Iterator<Item = &MetricRow> {
        self.metrics.iter().filter(|m| m.is_comparable())
    }

    /// Metrics worth showing: a usable comparison, or a measured value
    /// that cannot be compared but is still real.
    pub fn reportable_metrics(&self) -> impl Iterator<Item = &MetricRow> {
        self.metrics
            .iter()
            .filter(|m| m.is_comparable() || m.has_standalone_value())
    }
}

/// A complete, self-describing report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub developer: String,
    pub baseline: Period,
    pub comparison: Period,
    pub baseline_label: String,
    pub comparison_label: String,
    /// Whether the two periods are like-for-like.
    pub alignment: PeriodAlignment,
    /// Warning text when they are not.
    pub period_warning: Option<String>,
    pub generated_at: DateTime<Utc>,
    pub methodology_version: u32,
    pub event_schema_version: u32,
    pub sections: Vec<DimensionSection>,
    /// Per-source coverage for each period.
    pub source_coverage: Vec<SourceCoverageRow>,
    /// Limitations that apply to the whole report.
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceCoverageRow {
    pub platform: String,
    pub baseline: Coverage,
    pub comparison: Coverage,
}

/// Limitations that apply to every ROI report, surfaced prominently
/// rather than buried.
pub fn standing_limitations() -> Vec<String> {
    vec![
        "Public software engineering activity cannot establish productivity, hours worked, \
         private output, software quality or business value."
            .into(),
        "A year-over-year change is not evidence of causation. This report measures whether \
         observable activity changed during a period of widespread AI adoption, not whether \
         AI caused any change."
            .into(),
        "Confounding factors not visible in this data include employment changes, shifts \
         between public and private work, pre-existing growth trends, changes in \
         responsibilities, repository transfers, automated release pipelines, monorepo \
         adoption, squash merging and changes in commit or release conventions."
            .into(),
        "Any AI usage or inference spending shown is self-reported. ROI never infers AI use \
         from activity levels, commit messages or coding style."
            .into(),
        "Metrics are independent and may disagree with one another. There is deliberately no \
         single productivity score."
            .into(),
    ]
}

/// Assembles a report from supplied metric values.
///
/// Values are pushed in by a caller that knows how to read them from
/// storage, keeping this type free of query logic and easy to test.
pub struct ReportBuilder {
    developer: String,
    periods: PeriodPair,
    values: Vec<(String, MetricValue, MetricValue)>,
    coverage: Vec<SourceCoverageRow>,
    extra_limitations: Vec<String>,
}

impl ReportBuilder {
    pub fn new(developer: impl Into<String>, periods: PeriodPair) -> Self {
        Self {
            developer: developer.into(),
            periods,
            values: Vec::new(),
            coverage: Vec::new(),
            extra_limitations: Vec::new(),
        }
    }

    /// Supply both period values for a metric.
    pub fn metric(
        mut self,
        id: impl Into<String>,
        baseline: MetricValue,
        comparison: MetricValue,
    ) -> Self {
        self.values.push((id.into(), baseline, comparison));
        self
    }

    pub fn source_coverage(
        mut self,
        platform: SourcePlatform,
        baseline: Coverage,
        comparison: Coverage,
    ) -> Self {
        self.coverage.push(SourceCoverageRow {
            platform: platform.slug().to_string(),
            baseline,
            comparison,
        });
        self
    }

    pub fn limitation(mut self, text: impl Into<String>) -> Self {
        self.extra_limitations.push(text.into());
        self
    }

    /// Build the report.
    ///
    /// Every metric in the catalog gets a row. A metric with no supplied
    /// value appears as unsupported rather than being omitted, so a reader
    /// can see what ROI knows it is not measuring.
    pub fn build(self) -> Report {
        let mut sections = Vec::new();

        for dimension in Dimension::ALL {
            let mut metrics = Vec::new();
            for def in for_dimension(dimension) {
                let supplied = self.values.iter().find(|(id, _, _)| id == def.id);

                let (baseline, comparison) = match supplied {
                    Some((_, b, c)) => (b.clone(), c.clone()),
                    None => {
                        let reason = if def.implemented {
                            "no data was collected for this metric in this run"
                        } else {
                            "metric is declared but not yet implemented"
                        };
                        (
                            MetricValue::unsupported(self.periods.baseline, reason),
                            MetricValue::unsupported(self.periods.comparison, reason),
                        )
                    }
                };

                let cmp = Comparison::new(def.id, baseline, comparison, def.direction);
                metrics.push(MetricRow::from_comparison(def, &cmp));
            }

            sections.push(DimensionSection {
                slug: dimension.slug().to_string(),
                title: dimension.title().to_string(),
                caveat: dimension.caveat().to_string(),
                metrics,
            });
        }

        let mut limitations = standing_limitations();
        limitations.extend(self.extra_limitations);
        if let Some(w) = self.periods.mismatch_warning() {
            limitations.insert(0, w);
        }

        Report {
            developer: self.developer,
            baseline: self.periods.baseline,
            comparison: self.periods.comparison,
            baseline_label: self.periods.baseline.label(),
            comparison_label: self.periods.comparison.label(),
            alignment: self.periods.alignment(),
            period_warning: self.periods.mismatch_warning(),
            generated_at: Utc::now(),
            methodology_version: METHODOLOGY_VERSION,
            event_schema_version: roi_core::EVENT_SCHEMA_VERSION,
            sections,
            source_coverage: self.coverage,
            limitations,
        }
    }
}

impl Report {
    /// Find a metric row by id across all sections.
    pub fn metric(&self, id: &str) -> Option<&MetricRow> {
        self.sections
            .iter()
            .flat_map(|s| s.metrics.iter())
            .find(|m| m.id == id)
    }

    /// Metrics that produced a usable comparison, for the overview.
    pub fn headline_metrics(&self) -> Vec<&MetricRow> {
        const HEADLINE: [&str; 5] = [
            "commits_authored",
            "repositories_created",
            "unique_logical_releases",
            "package_versions_published",
            "packages_first_published",
        ];
        HEADLINE
            .iter()
            .filter_map(|id| self.metric(id))
            .filter(|m| m.is_comparable())
            .collect()
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn pair() -> PeriodPair {
        PeriodPair::calendar_years(2025, 2026)
    }

    fn report_with_commits(b: f64, c: f64) -> Report {
        ReportBuilder::new("ducks", pair())
            .metric(
                "commits_authored",
                MetricValue::complete(b, pair().baseline),
                MetricValue::complete(c, pair().comparison),
            )
            .build()
    }

    #[test]
    fn every_dimension_gets_a_section() {
        let r = report_with_commits(1448.0, 8545.0);
        assert_eq!(r.sections.len(), Dimension::ALL.len());
        assert!(r.sections.iter().all(|s| !s.caveat.is_empty()));
    }

    #[test]
    fn a_supplied_metric_carries_its_comparison_and_documentation() {
        let r = report_with_commits(1448.0, 8545.0);
        let m = r.metric("commits_authored").unwrap();
        assert_eq!(m.change, "5.9x");
        assert_eq!(m.absolute_change, Some(7097.0));
        assert!(m.definition.contains("default branch"));
        assert!(m.provenance.contains("contributionsCollection"));
        assert!(!m.limitations.is_empty());
    }

    #[test]
    fn an_unsupplied_metric_is_unsupported_not_zero() {
        let r = report_with_commits(1.0, 2.0);
        let m = r.metric("unique_logical_releases").unwrap();
        assert!(matches!(m.coverage, Coverage::Unsupported { .. }));
        assert_eq!(m.change, "n/a");
        assert!(!m.is_comparable());
    }

    #[test]
    fn unimplemented_metrics_say_so_rather_than_vanishing() {
        let r = report_with_commits(1.0, 2.0);
        let m = r.metric("ci_success_rate").unwrap();
        assert!(matches!(m.coverage, Coverage::Unsupported { .. }));
        assert!(m.coverage.detail().unwrap().contains("not yet implemented"));
    }

    #[test]
    fn growth_from_zero_renders_without_a_multiplier() {
        let r = ReportBuilder::new("ducks", pair())
            .metric(
                "packages_first_published",
                MetricValue::observed_zero(pair().baseline),
                MetricValue::complete(12.0, pair().comparison),
            )
            .build();
        let m = r.metric("packages_first_published").unwrap();
        assert_eq!(m.change, "new (+12)");
        assert_eq!(m.percent_change, None);
        assert_eq!(m.absolute_change, Some(12.0));
    }

    #[test]
    fn standing_limitations_are_always_present() {
        let r = report_with_commits(1.0, 2.0);
        let text = r.limitations.join(" ");
        assert!(text.contains("not evidence of causation"));
        assert!(text.contains("self-reported"));
        assert!(text.contains("no single productivity score"));
    }

    #[test]
    fn a_mismatched_period_pair_warns_at_the_top_of_the_limitations() {
        let as_of = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();
        let mismatched = PeriodPair::new(
            Period::calendar_year(2025),
            Period::year_to_date(2026, as_of),
        );
        let r = ReportBuilder::new("ducks", mismatched).build();
        assert_eq!(r.alignment, PeriodAlignment::Mismatched);
        assert!(r.period_warning.is_some());
        assert!(r.limitations[0].contains("different extents"));
    }

    #[test]
    fn matching_year_to_date_periods_produce_no_warning() {
        let as_of = Utc.with_ymd_and_hms(2026, 12, 9, 0, 0, 0).unwrap();
        let r = ReportBuilder::new("ducks", PeriodPair::year_to_date(2025, 2026, as_of)).build();
        assert_eq!(r.alignment, PeriodAlignment::YearToDate);
        assert!(r.period_warning.is_none());
    }

    #[test]
    fn source_coverage_distinguishes_zero_from_failure() {
        let r = ReportBuilder::new("ducks", pair())
            .source_coverage(
                SourcePlatform::Npm,
                Coverage::ObservedZero,
                Coverage::ObservedZero,
            )
            .source_coverage(
                SourcePlatform::PyPI,
                Coverage::Unavailable {
                    reason: "503".into(),
                },
                Coverage::Unavailable {
                    reason: "503".into(),
                },
            )
            .build();

        let npm = r
            .source_coverage
            .iter()
            .find(|c| c.platform == "npm")
            .unwrap();
        let pypi = r
            .source_coverage
            .iter()
            .find(|c| c.platform == "pypi")
            .unwrap();
        assert!(npm.baseline.is_comparable());
        assert!(!pypi.baseline.is_comparable());
    }

    #[test]
    fn the_report_serializes_to_json() {
        let r = report_with_commits(1448.0, 8545.0);
        let json = r.to_json().unwrap();
        assert!(json.contains("commits_authored"));
        assert!(json.contains("methodology_version"));
        // Round-trips, which is what makes a snapshot reproducible.
        let back: Report = serde_json::from_str(&json).unwrap();
        assert_eq!(back.metric("commits_authored").unwrap().change, "5.9x");
    }

    #[test]
    fn headline_metrics_skip_uncollected_ones() {
        let r = report_with_commits(1448.0, 8545.0);
        let headline = r.headline_metrics();
        // Only commits was supplied, so only commits is headline-worthy.
        assert_eq!(headline.len(), 1);
        assert_eq!(headline[0].id, "commits_authored");
    }

    #[test]
    fn the_report_records_its_methodology_version() {
        let r = report_with_commits(1.0, 2.0);
        assert_eq!(r.methodology_version, METHODOLOGY_VERSION);
        assert_eq!(r.event_schema_version, roi_core::EVENT_SCHEMA_VERSION);
    }
}
