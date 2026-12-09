//! CSV export.
//!
//! One row per metric, carrying coverage alongside the values so a
//! spreadsheet cannot silently treat missing data as zero.

use roi_analysis::Report;

/// Render a report as CSV.
pub fn to_csv(report: &Report) -> String {
    let mut out = String::new();
    out.push_str(
        "dimension,metric_id,metric_title,baseline_period,baseline_value,baseline_coverage,\
         comparison_period,comparison_value,comparison_coverage,absolute_change,\
         percent_change,ratio,direction,comparable\n",
    );

    for section in &report.sections {
        for m in &section.metrics {
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
                escape(&section.title),
                escape(&m.id),
                escape(&m.title),
                escape(&report.baseline_label),
                // An empty cell, not a zero, when there is no measurement.
                m.baseline.value.map(fmt_num).unwrap_or_default(),
                escape(m.baseline.coverage.label()),
                escape(&report.comparison_label),
                m.comparison.value.map(fmt_num).unwrap_or_default(),
                escape(m.comparison.coverage.label()),
                m.absolute_change.map(fmt_num).unwrap_or_default(),
                m.percent_change.map(fmt_num).unwrap_or_default(),
                escape(&m.change),
                escape(direction_label(m.direction)),
                m.is_comparable(),
            ));
        }
    }
    out
}

fn fmt_num(x: f64) -> String {
    if x.fract().abs() < f64::EPSILON {
        format!("{}", x as i64)
    } else {
        format!("{x:.4}")
    }
}

fn direction_label(d: roi_metrics::Direction) -> &'static str {
    match d {
        roi_metrics::Direction::HigherIsMore => "higher_is_more",
        roi_metrics::Direction::HigherIsWorse => "higher_is_worse",
        roi_metrics::Direction::Neutral => "neutral",
    }
}

/// Quote a field if it contains a delimiter, quote or newline.
fn escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roi_analysis::ReportBuilder;
    use roi_core::PeriodPair;
    use roi_metrics::MetricValue;

    fn report() -> Report {
        let pair = PeriodPair::calendar_years(2025, 2026);
        ReportBuilder::new("ducks", pair)
            .metric(
                "commits_authored",
                MetricValue::complete(1448.0, pair.baseline),
                MetricValue::complete(8545.0, pair.comparison),
            )
            .metric(
                "packages_first_published",
                MetricValue::observed_zero(pair.baseline),
                MetricValue::complete(12.0, pair.comparison),
            )
            .build()
    }

    #[test]
    fn header_and_rows_are_present() {
        let csv = to_csv(&report());
        let lines: Vec<_> = csv.lines().collect();
        assert!(lines[0].starts_with("dimension,metric_id"));
        assert!(lines.len() > 10, "every catalog metric gets a row");
    }

    #[test]
    fn a_measured_metric_exports_its_values() {
        let csv = to_csv(&report());
        let row = csv
            .lines()
            .find(|l| l.contains("commits_authored"))
            .unwrap();
        assert!(row.contains("1448"));
        assert!(row.contains("8545"));
        assert!(row.contains("true"));
    }

    #[test]
    fn an_absent_value_exports_as_empty_not_zero() {
        let csv = to_csv(&report());
        let row = csv.lines().find(|l| l.contains("ci_success_rate")).unwrap();
        // Coverage says unsupported, and the value cells are empty.
        assert!(row.contains("unsupported"));
        assert!(row.contains(",,"), "missing values must be empty cells");
        assert!(row.contains("false"));
    }

    #[test]
    fn an_observed_zero_exports_as_an_explicit_zero() {
        let csv = to_csv(&report());
        let row = csv
            .lines()
            .find(|l| l.contains("packages_first_published"))
            .unwrap();
        assert!(row.contains("observed zero"));
        assert!(row.contains(",0,"));
    }

    #[test]
    fn fields_containing_commas_are_quoted() {
        assert_eq!(escape("a,b"), "\"a,b\"");
        assert_eq!(escape("plain"), "plain");
        assert_eq!(escape("say \"hi\""), "\"say \"\"hi\"\"\"");
    }

    #[test]
    fn direction_is_exported_so_consumers_know_which_way_is_better() {
        let csv = to_csv(&report());
        assert!(csv.contains("higher_is_more"));
        assert!(csv.contains("higher_is_worse"));
    }
}
