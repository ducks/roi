//! Markdown rendering.
//!
//! The Markdown report is the format intended to support a written
//! article, so it carries full methodology, provenance and limitations
//! rather than only the numbers.

use roi_analysis::Report;
use roi_core::period::PeriodAlignment;
use roi_metrics::Direction;

use crate::format_value;

/// Render a complete report as Markdown.
pub fn to_markdown(report: &Report) -> String {
    let mut out = String::new();

    out.push_str(&format!("# ROI report: {}\n\n", report.developer));
    out.push_str(&format!(
        "Comparing **{}** against **{}**.\n\n",
        report.baseline_label, report.comparison_label
    ));

    // Period alignment is stated up front, because a partial year compared
    // against a full one would otherwise mislead every number below.
    let alignment = match report.alignment {
        PeriodAlignment::FullCalendar => "Both periods cover a full calendar year.",
        PeriodAlignment::YearToDate => {
            "Both periods are truncated to the same elapsed portion of the year, \
             so the comparison is like-for-like."
        }
        PeriodAlignment::Mismatched => {
            "The two periods cover different extents. See the warning below."
        }
    };
    out.push_str(&format!("{alignment}\n\n"));

    if let Some(w) = &report.period_warning {
        out.push_str(&format!("> **Warning:** {w}\n\n"));
    }

    out.push_str(&format!(
        "| | |\n|---|---|\n| Generated | {} |\n| Methodology version | {} |\n\
         | Event schema version | {} |\n\n",
        report.generated_at.format("%Y-%m-%d %H:%M UTC"),
        report.methodology_version,
        report.event_schema_version
    ));

    // ---- Source coverage ------------------------------------------------
    if !report.source_coverage.is_empty() {
        out.push_str("## Source coverage\n\n");
        out.push_str(
            "What each source actually provided. An observed zero is a real measurement; \
             unavailable means the source could not be read and its absence must not be \
             read as zero.\n\n",
        );
        out.push_str(&format!(
            "| Source | {} | {} |\n|---|---|---|\n",
            report.baseline_label, report.comparison_label
        ));
        for row in &report.source_coverage {
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                row.platform,
                coverage_cell(&row.baseline),
                coverage_cell(&row.comparison)
            ));
        }
        out.push('\n');
    }

    // ---- Overview -------------------------------------------------------
    let headline = report.headline_metrics();
    if !headline.is_empty() {
        out.push_str("## Overview\n\n");
        out.push_str(&format!(
            "| Metric | {} | {} | Change |\n|---|---:|---:|---:|\n",
            report.baseline_label, report.comparison_label
        ));
        for m in &headline {
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                m.title,
                format_value(&m.baseline),
                format_value(&m.comparison),
                m.change
            ));
        }
        out.push('\n');
        out.push_str(
            "These are counts of observable public activity. They are not measurements of \
             productivity, and the change is not evidence of a cause.\n\n",
        );
    }

    // ---- Dimensions -----------------------------------------------------
    for section in &report.sections {
        // A section where nothing was collected adds noise, so it is
        // summarised rather than printed as a wall of "unsupported".
        let comparable: Vec<_> = section
            .metrics
            .iter()
            .filter(|m| m.is_comparable() || m.has_standalone_value())
            .collect();
        out.push_str(&format!("## {}\n\n", section.title));
        out.push_str(&format!("_{}_\n\n", section.caveat));

        if comparable.is_empty() {
            out.push_str("No metrics in this dimension were collected in this run.\n\n");
            continue;
        }

        out.push_str(&format!(
            "| Metric | {} | {} | Change | Rate-adjusted | Coverage |\n|---|---:|---:|---:|---:|---|\n",
            report.baseline_label, report.comparison_label
        ));
        for m in &comparable {
            let marker = match m.direction {
                // An increase here is not an improvement, so it is flagged
                // rather than presented as growth.
                Direction::HigherIsWorse => " ⚠",
                _ => "",
            };
            // A measured figure that cannot be compared across periods
            // is a snapshot, not a failed measurement. "n/a" would say
            // the wrong thing.
            let (change, normalized) = if m.is_comparable() {
                (m.change.clone(), m.normalized_change.clone())
            } else {
                ("snapshot".to_string(), String::new())
            };
            out.push_str(&format!(
                "| {}{} | {} | {} | {} | {} | {} |\n",
                m.title,
                marker,
                format_value(&m.baseline),
                format_value(&m.comparison),
                change,
                normalized,
                m.coverage.label()
            ));
        }
        out.push('\n');

        if comparable
            .iter()
            .any(|m| m.direction == Direction::HigherIsWorse)
        {
            out.push_str("⚠ marks a metric where an increase is not an improvement.\n\n");
        }

        // Metric definitions, so every number can be traced.
        out.push_str("<details>\n<summary>Metric definitions and provenance</summary>\n\n");
        for m in &comparable {
            out.push_str(&format!("**{}** (`{}`)\n\n", m.title, m.id));
            out.push_str(&format!("- Definition: {}\n", m.definition));
            out.push_str(&format!("- Source: {}\n", m.provenance));
            out.push_str(&format!("- Limitations: {}\n", m.limitations));
            if let Some(d) = m.coverage.detail() {
                out.push_str(&format!("- Coverage note: {d}\n"));
            }
            out.push('\n');
        }
        out.push_str("</details>\n\n");
    }

    // ---- Metrics not collected -----------------------------------------
    let uncollected: Vec<_> = report
        .sections
        .iter()
        .flat_map(|s| s.metrics.iter())
        .filter(|m| !m.is_comparable() && !m.has_standalone_value())
        .collect();
    if !uncollected.is_empty() {
        out.push_str("## Metrics not available in this report\n\n");
        out.push_str("Listed so that what ROI is not measuring is as visible as what it is.\n\n");
        for m in uncollected {
            out.push_str(&format!(
                "- **{}**: {}\n",
                m.title,
                m.coverage.detail().unwrap_or("not collected")
            ));
        }
        out.push('\n');
    }

    // ---- Limitations ----------------------------------------------------
    out.push_str("## Limitations\n\n");
    for l in &report.limitations {
        out.push_str(&format!("- {l}\n"));
    }
    out.push('\n');

    out.push_str(&format!(
        "---\n\nGenerated by ROI, methodology version {}. \
         Reproduce with:\n\n```sh\nroi compare {} --baseline {} --comparison {}\n```\n",
        report.methodology_version,
        report.developer,
        report.baseline.start.format("%Y-%m-%d"),
        report.comparison.start.format("%Y-%m-%d"),
    ));

    out
}

fn coverage_cell(c: &roi_core::Coverage) -> String {
    match c.detail() {
        Some(d) => format!("{} ({})", c.label(), d),
        None => c.label().to_string(),
    }
}

/// A compact summary table, for a terminal.
pub fn to_summary_table(report: &Report) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{:<42} {:>12} {:>12} {:>10}\n",
        "Metric", report.baseline_label, report.comparison_label, "Change"
    ));
    out.push_str(&format!("{}\n", "-".repeat(80)));

    for section in &report.sections {
        let comparable: Vec<_> = section.reportable_metrics().collect();
        if comparable.is_empty() {
            continue;
        }
        out.push_str(&format!("\n{}\n", section.title.to_uppercase()));
        for m in comparable {
            let flag = if m.direction == Direction::HigherIsWorse {
                " (!)"
            } else {
                ""
            };
            // A measured figure that cannot be compared across periods
            // is a snapshot, not a failed measurement.
            let change = if m.is_comparable() {
                m.change.as_str()
            } else {
                "snapshot"
            };
            out.push_str(&format!(
                "{:<42} {:>12} {:>12} {:>10}\n",
                truncate(&format!("{}{}", m.title, flag), 42),
                format_value(&m.baseline),
                format_value(&m.comparison),
                change
            ));
        }
    }
    out
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n - 1).collect::<String>() + "…"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roi_analysis::ReportBuilder;
    use roi_core::{Coverage, Period, PeriodPair, SourcePlatform};
    use roi_metrics::MetricValue;

    fn sample_report() -> Report {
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
            .metric(
                "backlog_growth",
                MetricValue::complete(5.0, pair.baseline),
                MetricValue::complete(40.0, pair.comparison),
            )
            .source_coverage(
                SourcePlatform::Npm,
                Coverage::ObservedZero,
                Coverage::ObservedZero,
            )
            .source_coverage(
                SourcePlatform::PyPI,
                Coverage::Unavailable {
                    reason: "no maintainer API".into(),
                },
                Coverage::Unavailable {
                    reason: "no maintainer API".into(),
                },
            )
            .build()
    }

    #[test]
    fn renders_the_headline_table_with_formatted_numbers() {
        let md = to_markdown(&sample_report());
        assert!(md.contains("# ROI report: ducks"));
        assert!(md.contains("1,448"));
        assert!(md.contains("8,545"));
        assert!(md.contains("5.9x"));
    }

    #[test]
    fn growth_from_zero_is_not_rendered_as_a_multiplier() {
        let md = to_markdown(&sample_report());
        assert!(md.contains("new (+12)"));
        // Check the rendered change cells specifically. A loose substring
        // search would false-positive on the word "inference" in the
        // standing limitations.
        for token in ["inf%", "infx", "NaN", "inf x", "∞"] {
            assert!(!md.contains(token), "report must not render {token}");
        }
        // No multiplier is offered for a zero baseline.
        let row = md
            .lines()
            .find(|l| l.contains("Packages first published"))
            .unwrap();
        assert!(row.contains("new (+12)"));
        assert!(
            !row.contains('x'),
            "a zero baseline has no multiplier: {row}"
        );
    }

    #[test]
    fn metrics_where_more_is_worse_are_flagged_not_coloured_as_growth() {
        let md = to_markdown(&sample_report());
        // backlog_growth rose 8x, which is not an achievement.
        assert!(md.contains("⚠"));
        assert!(md.contains("an increase is not an improvement"));
    }

    #[test]
    fn source_coverage_separates_observed_zero_from_unavailable() {
        let md = to_markdown(&sample_report());
        assert!(md.contains("observed zero"));
        assert!(md.contains("unavailable"));
        assert!(md.contains("no maintainer API"));
    }

    #[test]
    fn every_rendered_metric_carries_its_provenance() {
        let md = to_markdown(&sample_report());
        assert!(md.contains("Definition:"));
        assert!(md.contains("Source:"));
        assert!(md.contains("Limitations:"));
        assert!(md.contains("contributionsCollection"));
    }

    #[test]
    fn limitations_are_always_rendered() {
        let md = to_markdown(&sample_report());
        assert!(md.contains("## Limitations"));
        assert!(md.contains("not evidence of causation"));
    }

    #[test]
    fn uncollected_metrics_are_listed_rather_than_hidden() {
        let md = to_markdown(&sample_report());
        assert!(md.contains("## Metrics not available in this report"));
    }

    #[test]
    fn the_report_includes_a_reproduction_command() {
        let md = to_markdown(&sample_report());
        assert!(md.contains("roi compare ducks"));
        assert!(md.contains("--baseline 2025-01-01"));
    }

    #[test]
    fn a_mismatched_period_renders_a_visible_warning() {
        use chrono::{TimeZone, Utc};
        let as_of = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();
        let pair = PeriodPair::new(
            Period::calendar_year(2025),
            Period::year_to_date(2026, as_of),
        );
        let md = to_markdown(&ReportBuilder::new("ducks", pair).build());
        assert!(md.contains("> **Warning:**"));
        assert!(md.contains("different extents"));
    }

    #[test]
    fn the_summary_table_renders_for_a_terminal() {
        let table = to_summary_table(&sample_report());
        assert!(table.contains("DEVELOPMENT ACTIVITY"));
        assert!(table.contains("1,448"));
        // A worse-is-higher metric is marked in plain text too.
        assert!(table.contains("(!)"));
    }
}
